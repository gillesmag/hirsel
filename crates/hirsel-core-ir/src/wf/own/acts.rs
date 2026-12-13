use super::*;

pub(in crate::wf) enum Act {
    Use(AddressId),
    Reach(AddressId),
    ReadPacket(ValueId),
    Drop(AddressId),
    Write(AddressId),
    Refill(AddressId),
    Mutate(AddressId),
    Retag(AddressId, u32),
    ResultWrite(AddressId),
    Invalidate(AddressId),
    CopyToDest(AddressId),
    Begin(usize),
    Dead(usize),
    Flag(usize, Option<bool>),
    Fresh(usize),
    Lend(usize, bool),
    Derive(AddressId, AddressId),
    Consume(ValueId),
    Live(ValueId),
    Define(ValueId),
    Escape(Arg),
    MutArg(ValueId),
    ViewCall(Arg),
}

impl Own<'_> {
    pub(in crate::wf) fn acts(&self, m: &Module, i: &Inst, out: &mut Vec<Act>) {
        out.clear();
        match *i {
            Inst::Address { address, .. } => {
                if !self.deref_hits[address.index()].is_empty() {
                    out.push(Act::Reach(address));
                }
            }
            Inst::Read {
                result,
                address,
                mode,
            } => {
                out.push(Act::Use(address));
                if mode == ReadMode::Take {
                    out.push(Act::Drop(address));
                }
                if let Some(&ri) = self.read_idx.get(&result.index()) {
                    out.push(Act::Fresh(ri));
                }
                out.push(Act::Define(result));
            }
            Inst::Simd {
                op: SimdOp::From | SimdOp::Lanes,
                first,
                ..
            } => out.push(Act::ReadPacket(first)),
            Inst::Case { address, .. } => out.push(Act::Use(address)),
            Inst::Drop { address, .. } => out.push(Act::Drop(address)),
            Inst::Store { address, value } => {
                if self.modes.store_takes(self.b, address, value) {
                    out.push(Act::Consume(value));
                } else if self.modes.owned(value) || self.stale.tracks(value) {
                    out.push(Act::Live(value));
                }
                if self.stale.escapes(Arg::Value(value)) {
                    out.push(Act::Escape(Arg::Value(value)));
                }
                out.push(Act::Write(address));
                if let Some(f) = self.whole_flag(address) {
                    out.push(Act::Flag(
                        f,
                        self.consts.get(&value.index()).map(|&c| c != 0),
                    ));
                }
            }
            Inst::SetCase { address, case } => out.push(Act::Retag(address, case)),
            Inst::PutLanes { to: address, .. } | Inst::Closure { to: address, .. } => {
                out.push(Act::Write(address))
            }
            Inst::Carrier { to, kind } => {
                if let CarrierKind::Slice { from, .. }
                | CarrierKind::Column { from, .. }
                | CarrierKind::MapGroups { from }
                | CarrierKind::LocatorWindow { from }
                | CarrierKind::FrozenView { from } = kind
                {
                    out.push(Act::Use(from));
                }
                if let CarrierKind::Block { block, .. } = kind {
                    if self.modes.installs(to, block) {
                        out.push(Act::Consume(block));
                    } else if self.modes.owned(block) || self.stale.tracks(block) {
                        out.push(Act::Live(block));
                    }
                }
                out.push(Act::Write(to));
            }
            Inst::Copy { to, from, .. } | Inst::Move { to, from, .. } => {
                out.push(Act::Use(from));
                if let Inst::Copy {
                    transfer: Transfer::Move,
                    ..
                } = *i
                    && self.modes.owning[from.index()]
                {
                    out.push(Act::Drop(from));
                }
                out.push(
                    if matches!(
                        i,
                        Inst::Copy {
                            len: CopyLen::Whole,
                            ..
                        }
                    ) {
                        Act::Refill(to)
                    } else {
                        Act::Write(to)
                    },
                );
                if self.has_dest
                    && self.n.addrs[to.index()]
                        .iter()
                        .any(|p| p.root == self.slots)
                {
                    out.push(Act::CopyToDest(from));
                }
                if self.cleans[to.index()] || self.cleans[from.index()] {
                    out.push(Act::Derive(to, from));
                }
            }
            Inst::Grow { carrier, .. } | Inst::PromoteFrame { carrier } => {
                out.push(Act::Use(carrier));
                out.push(Act::Invalidate(carrier));
            }
            Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
                out.push(if matches!(i, Inst::StorageLive { .. }) {
                    Act::Begin(slot.index())
                } else {
                    Act::Dead(slot.index())
                });
                if self.guards.contains_key(&slot.index())
                    || self.reads_of_flag.contains_key(&slot.index())
                {
                    out.push(Act::Flag(slot.index(), None));
                }
            }
            Inst::Call { call } => {
                let site = &self.b.calls[call.index()];
                let sig = &m.signatures[site.signature.index()];
                let runtime = matches!(site.callee, Callee::Runtime(_));
                let args = site.args.get(&self.b.pools.args).unwrap_or_default();
                let dest = usize::from(sig.dest.is_some());
                let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                if !runtime {
                    if let Callee::Closure(a) = site.callee {
                        out.push(Act::ViewCall(Arg::Address(a)));
                    }
                    for (k, &arg) in args.iter().enumerate() {
                        match (
                            arg,
                            k.checked_sub(dest).and_then(|k| sig.params.get(k + skip)),
                        ) {
                            (
                                Arg::Address(a),
                                Some(Param::Address {
                                    loan: Loan::View | Loan::Take,
                                    ..
                                }),
                            ) => out.push(Act::ViewCall(Arg::Address(a))),
                            (
                                Arg::Value(v),
                                Some(Param::Borrow {
                                    loan: Loan::View, ..
                                }),
                            ) => out.push(Act::ViewCall(Arg::Value(v))),
                            _ => {}
                        }
                    }
                }
                if let Callee::Closure(a) = site.callee {
                    out.push(Act::Use(a));
                }
                for (k, arg) in args.iter().enumerate() {
                    let Arg::Address(a) = *arg else { continue };
                    match k.checked_sub(dest).map(|k| sig.params.get(k + skip)) {
                        None => out.push(Act::ResultWrite(a)),
                        Some(Some(Param::Address {
                            loan: Loan::Mut, ..
                        })) => {
                            out.push(Act::Use(a));
                            out.push(Act::Mutate(a));
                        }
                        _ => out.push(Act::Use(a)),
                    }
                }
                for (k, arg) in args.iter().enumerate() {
                    let Arg::Value(v) = *arg else { continue };
                    match k.checked_sub(dest).and_then(|k| sig.params.get(k + skip)) {
                        Some(Param::Own(_)) => out.push(Act::Consume(v)),
                        Some(Param::Borrow { loan, .. }) => {
                            out.push(Act::Live(v));
                            if *loan == Loan::Mut && self.stale.lends_payload(v) {
                                out.push(Act::MutArg(v));
                            }
                        }
                        _ => {}
                    }
                }
                for &arg in args.iter().filter(|&&a| self.stale.escapes(a)) {
                    out.push(Act::Escape(arg));
                }
                if let Some(&k) = self.lends.get(&call.index()) {
                    out.push(Act::Lend(k, sig.dest.is_none()));
                }
                let results = site.results.get(&self.b.pools.values).unwrap_or_default();
                out.extend(results.iter().map(|&r| Act::Define(r)));
            }
            Inst::Const { .. }
            | Inst::ReadStatic { .. }
            | Inst::FunctionRef { .. }
            | Inst::DescriptorRef { .. }
            | Inst::Unary { .. }
            | Inst::Binary { .. }
            | Inst::Compare { .. }
            | Inst::Convert { .. }
            | Inst::IntArith { .. }
            | Inst::MulAdd { .. }
            | Inst::ScalarUnary { .. }
            | Inst::UpdateMask { .. }
            | Inst::LayoutConst { .. }
            | Inst::CompactWidth { .. }
            | Inst::Simd { .. }
            | Inst::SimdTernary { .. }
            | Inst::SimdShuffle { .. }
            | Inst::SimdExtract { .. } => {}
            Inst::Pointer { result, .. } if self.stale.defines(result) => {
                out.push(Act::Define(result));
            }
            Inst::Pointer { .. } | Inst::Prefetch { .. } => {}
            Inst::Alloc { result, .. } | Inst::RegionOpen { result } => {
                out.push(Act::Define(result));
            }
            Inst::Free { block: v, .. }
            | Inst::RegionClose { region: v }
            | Inst::Release { node: v, .. } => out.push(Act::Consume(v)),
            Inst::Share { to, node, .. } => {
                out.push(Act::Live(node));
                if self.stale.escapes(Arg::Value(node)) {
                    out.push(Act::Escape(Arg::Value(node)));
                }
                out.push(Act::Define(to));
            }
            Inst::TryUnwrap { node, .. } => out.push(Act::Live(node)),
            Inst::Trim { block, region, .. } => {
                out.push(Act::Live(block));
                out.push(Act::Live(region));
            }
            Inst::LimitEnter { .. } | Inst::LimitExit => {}
            Inst::FrameAdmit { .. } | Inst::FrameActive { .. } | Inst::FrameRefund { .. } => {}
            Inst::SeqPush { carrier, from } => {
                out.push(Act::Use(carrier));
                out.push(Act::Drop(from));
                out.push(Act::Invalidate(carrier));
            }
            Inst::SeqPop { carrier, to } => {
                out.push(Act::Use(carrier));
                out.push(Act::Invalidate(carrier));
                out.push(Act::Write(to));
            }
            Inst::SeqTruncate { carrier, .. } => {
                out.push(Act::Use(carrier));
                out.push(Act::Invalidate(carrier));
            }
            Inst::Exchange { a, b } => {
                for x in [a, b] {
                    out.push(Act::Use(x));
                    out.push(Act::Invalidate(x));
                }
            }
            Inst::Step { .. }
            | Inst::StackCheck { .. }
            | Inst::BuiltinUse { .. }
            | Inst::LoopIteration => {}
        }
        let walked = match *i {
            Inst::Address { address, .. } | Inst::Pointer { address, .. } => Some(address),
            _ => None,
        };
        // A walk's base is used just before the act on the place it reaches, so a
        // drop through a borrow does not see the borrow it ends as already stale,
        // and a base given up by an earlier act of the instruction is still seen.
        let acted = out.len();
        for k in 0..acted {
            let act = std::mem::replace(&mut out[k], Act::Reach(AddressId(0)));
            let base = match act {
                Act::Use(a)
                | Act::Drop(a)
                | Act::Mutate(a)
                | Act::Refill(a)
                | Act::Write(a)
                | Act::Retag(a, _)
                | Act::ResultWrite(a)
                | Act::Invalidate(a) => self.modes.base[a.index()]
                    .filter(|&v| self.modes.owned(v) || self.stale.tracks(v)),
                _ => None,
            };
            if let Some(v) = base {
                out.push(Act::Live(v));
            }
            out.push(act);
        }
        out.drain(..acted);
        let pointer = matches!(i, Inst::Pointer { .. });
        if let Some(v) = walked
            .and_then(|a| self.modes.base[a.index()])
            .filter(|&v| self.modes.owned(v) || (pointer && self.stale.tracks(v)))
        {
            out.push(Act::Live(v));
        }
    }
}
