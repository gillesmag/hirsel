use super::*;

impl FastReachState<'_, '_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn visit_inst(
        &mut self,
        body: &Body,
        inst: &Inst,
        bepoch: u32,
        slots_seen: &mut [u32],
        addrs_seen: &mut [u32],
        calls_seen: &mut [u32],
        on_runtime: &mut impl FnMut(RtOp),
    ) {
        match inst {
            Inst::ReadStatic { data, .. } => self.visit_static(data.index()),
            Inst::FunctionRef { function, .. } => self.queue_func(function.index()),
            Inst::DescriptorRef {
                function, spawn, ..
            } => {
                self.queue_func(function.index());
                if let Some(spawn) = *spawn {
                    self.visit_type(spawn.x.index(), false);
                    self.visit_type(spawn.r.index(), false);
                }
            }
            Inst::Address { address, .. }
            | Inst::Read { address, .. }
            | Inst::Store { address, .. }
            | Inst::Pointer { address, .. }
            | Inst::Case { address, .. }
            | Inst::SetCase { address, .. } => {
                self.visit_address(body, *address, bepoch, slots_seen, addrs_seen);
            }
            Inst::FrameAdmit { storage, .. }
            | Inst::FrameActive { storage, .. }
            | Inst::FrameRefund { storage } => {
                self.visit_address(body, *storage, bepoch, slots_seen, addrs_seen);
            }
            Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
                self.visit_slot(body, *slot, bepoch, slots_seen);
            }
            Inst::Call { call } => self.visit_call(
                body, *call, bepoch, slots_seen, addrs_seen, calls_seen, on_runtime,
            ),
            Inst::Alloc {
                kind: AllocKind::Own { edge },
                place,
                ..
            } => {
                self.visit_field_refs(edge, false);
                if let AllocPlace::LentFrame(a) = *place {
                    self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
                }
            }
            Inst::Alloc {
                kind: AllocKind::Environment { ty } | AllocKind::Resource { ty, .. },
                place,
                ..
            } => {
                self.visit_type(ty.index(), false);
                if let AllocPlace::LentFrame(a) = *place {
                    self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
                }
            }
            Inst::Alloc { place, .. } => {
                if let AllocPlace::LentFrame(a) = *place {
                    self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
                }
            }
            Inst::Drop { address, ty, .. } => {
                self.visit_address(body, *address, bepoch, slots_seen, addrs_seen);
                self.visit_type(ty.index(), false);
            }
            Inst::Mark { address, ty, .. } | Inst::Unmark { address, ty, .. } => {
                self.visit_address(body, *address, bepoch, slots_seen, addrs_seen);
                match *ty {
                    PlaceTy::Declared(ty) => self.visit_type(ty.index(), false),
                    PlaceTy::Value(Ty::Ptr(pt)) => self.visit_pointee(pt.index(), false),
                    PlaceTy::Value(_) => {}
                }
            }
            Inst::Closure { to, .. } => {
                self.visit_address(body, *to, bepoch, slots_seen, addrs_seen);
            }
            Inst::Carrier { to, kind } => {
                self.visit_address(body, *to, bepoch, slots_seen, addrs_seen);
                match *kind {
                    CarrierKind::Slice { from, .. } | CarrierKind::Column { from, .. } => {
                        self.visit_address(body, from, bepoch, slots_seen, addrs_seen);
                    }
                    CarrierKind::Frame { storage, .. } => {
                        self.visit_address(body, storage, bepoch, slots_seen, addrs_seen);
                    }
                    CarrierKind::Static { data, .. } | CarrierKind::StaticComputed { data } => {
                        self.visit_static(data.index());
                    }
                    CarrierKind::Empty
                    | CarrierKind::Block { .. }
                    | CarrierKind::DescriptorIdentity { .. }
                    | CarrierKind::DescriptorRevision { .. } => {}
                }
            }
            Inst::Release { ty, .. } | Inst::CompactWidth { ty, .. } => {
                self.visit_type(ty.index(), false);
            }
            Inst::LayoutConst { query, .. } => match query {
                LayoutQuery::FieldSize(field) | LayoutQuery::FrameCapacity(field) => {
                    self.visit_field_refs(field, false);
                }
                LayoutQuery::HeldSize(ty) | LayoutQuery::BlockSize { ty, .. } => {
                    self.visit_type(ty.index(), false);
                }
                LayoutQuery::Target => {}
            },
            Inst::Const { .. }
            | Inst::Unary { .. }
            | Inst::Binary { .. }
            | Inst::Compare { .. }
            | Inst::Convert { .. }
            | Inst::IntArith { .. }
            | Inst::MulAdd { .. }
            | Inst::ScalarUnary { .. }
            | Inst::UpdateMask { .. }
            | Inst::Free { .. }
            | Inst::Copy { .. }
            | Inst::Grow { .. }
            | Inst::RegionOpen { .. }
            | Inst::RegionClose { .. }
            | Inst::Trim { .. }
            | Inst::LimitEnter { .. }
            | Inst::LimitExit
            | Inst::Share { .. }
            | Inst::TryUnwrap { .. }
            | Inst::Step { .. }
            | Inst::PromoteFrame { .. }
            | Inst::Simd { .. }
            | Inst::PutLanes { .. }
            | Inst::BuiltinUse { .. }
            | Inst::Move { .. }
            | Inst::Prefetch { .. }
            | Inst::StackCheck { .. }
            | Inst::LoopIteration
            | Inst::SimdTernary { .. }
            | Inst::SimdShuffle { .. }
            | Inst::SimdExtract { .. } => {}
        }
    }
}

impl FastReachState<'_, '_> {
    fn visit_call(
        &mut self,
        body: &Body,
        call: CallId,
        bepoch: u32,
        slots_seen: &mut [u32],
        addrs_seen: &mut [u32],
        calls_seen: &mut [u32],
        on_runtime: &mut impl FnMut(RtOp),
    ) {
        let idx = call.index();
        if calls_seen[idx] == bepoch {
            return;
        }
        calls_seen[idx] = bepoch;
        let c = &body.calls[idx];
        match c.callee {
            Callee::Direct(f) => self.queue_func(f.index()),
            Callee::Indirect(_) | Callee::PackExport(_) => {}
            Callee::Closure(a) => self.visit_address(body, a, bepoch, slots_seen, addrs_seen),
            Callee::Runtime(op) => {
                on_runtime(op);
                self.visit_rtop(op);
            }
        }
        self.visit_sig(c.signature.index(), false);
        for arg in c.args.get(&body.pools.args).unwrap() {
            if let Arg::Address(a) = *arg {
                self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
            }
        }
    }
}
