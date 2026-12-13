use super::*;

pub(super) enum EntryUse {
    Proven,
    Unproven,
    Retire,
}

pub(super) fn meta_of(p: &Pl) -> Pl {
    let mut m = p.clone();
    m.steps.push((0, 0, 0));
    m
}

impl Analysis<'_> {
    pub(super) fn is_exclusive_param(&self, pl: &Pl) -> bool {
        self.addr_param_roots.get(&pl.root) == Some(&true)
            && !pl.steps.iter().any(|&(k, ..)| matches!(k, 6 | 7))
    }

    fn entry_part(&self, a: AddressId) -> Option<(&Pl, Part)> {
        self.addr_storage[a.index()]
            .entry
            .as_ref()
            .map(|(e, p)| (e, *p))
    }

    fn used_addresses(&self, inst: &Inst) -> Vec<AddressId> {
        if let Inst::Address { address, .. } = *inst {
            return vec![address];
        }
        let n = self.b.values.len();
        let mut out = Vec::new();
        crate::extent::visit_operands(
            self.b,
            inst,
            |u| {
                if u >= n {
                    out.push(AddressId((u - n) as u32));
                }
            },
            |_| {},
        );
        out
    }

    pub(super) fn touches_entry(&self, inst: &Inst) -> bool {
        self.used_addresses(inst).into_iter().any(|a| {
            let s = &self.addr_storage[a.index()];
            s.entry.is_some() || !s.live.is_empty()
        })
    }

    pub(super) fn entry_use(&self, st: &State, inst: &Inst) -> EntryUse {
        let live = |e: &Pl| st.mem.live.contains(e);
        let held = |a: AddressId| self.addr_storage[a.index()].live.iter().all(live);
        let used = self.used_addresses(inst);
        if !used.iter().any(|&a| {
            let s = &self.addr_storage[a.index()];
            s.entry.is_some() || !s.live.is_empty()
        }) {
            return EntryUse::Proven;
        }
        let mut ok = used.iter().all(|&a| held(a));
        match *inst {
            Inst::Address { .. } => {}
            Inst::Read { address, .. } => {
                if let Some((e, Part::Whole)) = self.entry_part(address) {
                    ok &= live(e);
                }
            }
            Inst::Store { address, value } => match self.entry_part(address) {
                Some((_, Part::Meta)) if st.val.canon(self.term_of(value)) == Term::Const(0) => {
                    return if ok {
                        EntryUse::Retire
                    } else {
                        EntryUse::Unproven
                    };
                }
                Some((e, Part::Meta | Part::Whole)) => ok &= live(e),
                _ => {}
            },
            Inst::Exchange { a, b }
                if matches!(self.entry_part(a), Some((_, Part::Whole)))
                    && matches!(self.entry_part(b), Some((_, Part::Whole))) => {}
            Inst::Copy { to, from, len, .. } | Inst::Move { to, from, len }
                if len != CopyLen::Whole
                    && [to, from]
                        .iter()
                        .any(|&x| self.addr_storage[x.index()].entry.is_some()) =>
            {
                ok = false;
            }
            Inst::PutLanes { to, .. } if self.addr_storage[to.index()].entry.is_some() => {
                ok = false;
            }
            _ => {
                for &a in &used {
                    if let Some((e, Part::Whole | Part::Meta)) = self.entry_part(a) {
                        ok &= live(e);
                    }
                }
            }
        }
        if ok {
            EntryUse::Proven
        } else {
            EntryUse::Unproven
        }
    }

    pub(super) fn read_meta(&self, st: &mut State, address: AddressId, result: ValueId) {
        if let Some((e, Part::Meta)) = self.entry_part(address)
            && !e.cut
        {
            if st.mem.live.contains(e) {
                st.val.add_lt(Term::Const(0), Term::Val(result.0));
            }
            st.mem.meta_vals.insert(result.0, e.clone());
        }
    }

    pub(super) fn stored_meta(
        &self,
        st: &mut State,
        address: AddressId,
        value: ValueId,
        was: bool,
    ) {
        if let Some((e, Part::Meta)) = self.entry_part(address)
            && was
            && st.val.proves_lt(Term::Const(0), self.term_of(value))
        {
            st.mem.live.insert(e.clone());
        }
    }

    pub(super) fn meta_live(&self, st: &State, address: AddressId) -> bool {
        matches!(self.entry_part(address), Some((e, Part::Meta)) if st.mem.live.contains(e))
    }

    pub(super) fn deduce_live(&self, st: &mut State) {
        let found: Vec<Pl> = st
            .mem
            .meta_vals
            .iter()
            .filter(|&(&v, e)| {
                !st.mem.live.contains(e) && st.val.proves_lt(Term::Const(0), Term::Val(v))
            })
            .map(|(_, e)| e.clone())
            .collect();
        st.mem.live.extend(found);
    }
}
