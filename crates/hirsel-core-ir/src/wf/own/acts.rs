use super::*;

impl Own<'_> {
    pub(in crate::wf) fn acts(&self, m: &Module, i: &Inst, out: &mut Vec<Act>) {
        out.clear();
        match *i {
            Inst::Address { address, .. } => {
                if !self.deref_hits[address.index()].is_empty() {
                    out.push(Act::Use(address));
                }
            }
            Inst::Read {
                result, address, ..
            } => {
                out.push(Act::Use(address));
                if let Some(&ri) = self.read_idx.get(&result.index()) {
                    out.push(Act::Fresh(ri));
                }
            }
            Inst::Simd {
                op: SimdOp::From | SimdOp::Lanes,
                first,
                ..
            } => out.push(Act::ReadPacket(first)),
            Inst::Case { address, .. } => out.push(Act::Use(address)),
            Inst::Drop { address, .. } => out.push(Act::Drop(address)),
            Inst::Store { address, value } => {
                out.push(Act::Write(address));
                if let Some(f) = self.whole_flag(address) {
                    out.push(Act::Flag(
                        f,
                        self.consts.get(&value.index()).map(|&c| c != 0),
                    ));
                }
            }
            Inst::SetCase { address, .. }
            | Inst::PutLanes { to: address, .. }
            | Inst::Closure { to: address, .. } => out.push(Act::Write(address)),
            Inst::Carrier { to, kind } => {
                if let CarrierKind::Slice { from, .. } | CarrierKind::Column { from, .. } = kind {
                    out.push(Act::Use(from));
                }
                out.push(Act::Write(to));
            }
            Inst::Copy { to, from, .. } | Inst::Move { to, from, .. } => {
                out.push(Act::Use(from));
                out.push(Act::Write(to));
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
                if let Callee::Closure(a) = site.callee {
                    out.push(Act::Use(a));
                }
                let args = site.args.get(&self.b.pools.args).unwrap_or_default();
                let dest = usize::from(sig.dest.is_some());
                let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                for (k, arg) in args.iter().enumerate() {
                    let Arg::Address(a) = *arg else { continue };
                    match k.checked_sub(dest).map(|k| sig.params.get(k + skip)) {
                        None => out.push(Act::ResultWrite(a)),
                        Some(Some(Param::Address {
                            loan: Loan::Mut, ..
                        })) => out.push(Act::Write(a)),
                        _ => out.push(Act::Use(a)),
                    }
                }
                if let Some(&k) = self.lends.get(&call.index()) {
                    out.push(Act::Lend(k, sig.dest.is_none()));
                }
            }
            _ => {}
        }
    }
}
