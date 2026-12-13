//! Memory-fact kills for writes and calls (COREIR-POINTER-PROVENANCE §4.2).

use super::*;

impl Analysis<'_> {
    pub(super) fn kill_cursors(&self, st: &mut State, inst: &Inst) {
        // Slot numbers below slots.len() name private locals. The remaining
        // roots are snapshots of direct exclusive scalar parameters. A write,
        // possible alias or escape ends all such bindings, even on a call's
        // failure path. Only SSA equalities between earlier reads survive.
        if !st.mem.slot_u64.is_empty()
            && !matches!(
                inst,
                Inst::Read {
                    mode: ReadMode::Bits,
                    ..
                } | Inst::Address { .. }
                    | Inst::Const { .. }
                    | Inst::Compare { .. }
                    | Inst::Binary { .. }
                    | Inst::IntArith { .. }
                    | Inst::Unary { .. }
                    | Inst::BuiltinUse { .. }
                    | Inst::ScalarUnary { .. }
                    | Inst::Convert { .. }
                    | Inst::Step { .. }
            )
        {
            st.mem.slot_u64.retain(|&root, _| root < self.b.slots.len());
        }
    }
    pub(super) fn scalar_root(&self, address: AddressId, inst: &Inst) -> Option<usize> {
        let pl = &self.exact_pl[address.index()];
        let info = &self.b.addresses[address.index()];
        let private = pl.root < self.b.slots.len()
            && self.slot_private[pl.root]
            && self.b.slots[pl.root] == PlaceTy::Value(Ty::Scalar(Scalar::U64));
        let cursor = self.is_exclusive_param(pl)
            && matches!(info.base, AddressBase::Value(v) if pl.root == self.b.slots.len()+v.index())
            && info.steps.len == 0
            && matches!(
                inst,
                Inst::Read {
                    mode: ReadMode::Bits,
                    ..
                }
            );
        (!pl.cut && pl.steps.is_empty() && (private || cursor)).then_some(pl.root)
    }

    /// Kill memory facts per §4.2's three-clause rule for a write to `written`.
    pub(super) fn kill_write(&self, st: &mut State, written: AddressId, write_kind: WriteKind) {
        self.kill_write_from(st, written, write_kind, false);
    }

    /// As [`Self::kill_write`] for a write of a run of elements or bytes from
    /// `written`: it may reach past the element `written` names, so it kills the
    /// case of every element of the sequence or array `written` is in.
    pub(super) fn kill_ranged_write(&self, st: &mut State, written: AddressId) {
        self.kill_write_from(st, written, WriteKind::General, true);
    }

    fn kill_write_from(
        &self,
        st: &mut State,
        written: AddressId,
        write_kind: WriteKind,
        ranged: bool,
    ) {
        let w_pl = &self.addr_pl[written.index()];
        let w_ty = self.b.addresses[written.index()].ty;

        // Kill must-facts (`cases`, `case_vals`, `carrier_words`, `pending_grow`),
        // keyed by exact elements unless the write spans a range of elements/bytes.
        let w_exact = if ranged {
            w_pl
        } else {
            &self.exact_pl[written.index()]
        };
        let (we_priv, we_direct) = (
            self.is_private(w_exact),
            self.is_direct_slot_or_param(w_exact),
        );
        let kills_variant = |p: &Pl, var_ty: TypeId| -> bool {
            if w_exact.root == p.root {
                if !overlap(w_exact, p) {
                    return false;
                }
                // Clause 1: a write strictly below `p` (into a `CaseField` of `p`) does not kill `Case(p, k)`.
                if is_strictly_below_variant(w_exact, p) {
                    return false;
                }
                return true;
            }
            if overlap(w_exact, p) {
                return true;
            }
            // Clause 3: different root. Distinct direct local slots and entry
            // address parameters do not share memory, nor does any private slot
            // share memory with a different root.
            if we_priv || self.is_private(p) || (we_direct && self.is_direct_slot_or_param(p)) {
                return false;
            }
            match write_kind {
                WriteKind::SeqWord(_) => false,
                WriteKind::General => type_may_contain_row(self.m, w_ty, var_ty),
            }
        };
        st.mem
            .cases
            .retain(|p, &mut (var_ty, _)| !kills_variant(p, var_ty));
        st.mem
            .case_vals
            .retain(|_, (p, var_ty)| !kills_variant(p, *var_ty));
        // A Live fact dies with any write that may reach its entry's `meta`.
        let we_excl = self.is_exclusive_param(w_exact);
        let kills_entry = |p: &Pl| -> bool {
            let meta = live::meta_of(p);
            if w_exact.root == meta.root || overlap(w_exact, &meta) {
                return overlap(w_exact, &meta);
            }
            // A `dest` or `mut` parameter's own bytes overlap no other argument's
            // place, nor anything the body reaches from another root (Loans).
            if we_priv
                || we_excl
                || self.is_private(p)
                || (we_direct && self.is_direct_slot_or_param(p))
            {
                return false;
            }
            match write_kind {
                WriteKind::SeqWord(_) => false,
                WriteKind::General => type_may_contain_carrier(self.m, w_ty),
            }
        };
        st.mem.live.retain(|p| !kills_entry(p));
        st.mem.meta_vals.retain(|_, p| !kills_entry(p));

        // Kill `carrier_words` and `pending_grow`.
        let w_storage = &self.addr_storage[written.index()];
        let inside_carrier_storage = |c_pl: &Pl| -> bool {
            let matches_acc = |acc: &StorageAccess| match acc {
                StorageAccess::Index { carrier, .. }
                | StorageAccess::MapHeader { carrier, .. }
                | StorageAccess::Byte { carrier, .. }
                | StorageAccess::MapGroups { carrier, .. } => carrier == c_pl,
                StorageAccess::DirectMapGroups => false,
            };
            w_storage.prefix.iter().any(matches_acc)
                || w_storage.trailing.as_ref().is_some_and(matches_acc)
        };
        let kills_carrier = |c_pl: &Pl, word: CarrierWord| -> bool {
            if matches!(write_kind, WriteKind::General) && !type_may_contain_carrier(self.m, w_ty) {
                return false;
            }
            if inside_carrier_storage(c_pl) {
                return false;
            }
            if w_exact.root == c_pl.root {
                if !overlap(w_exact, c_pl) {
                    return false;
                }
                if is_strictly_below_carrier(w_exact, c_pl, word) {
                    return false;
                }
                return true;
            }
            if overlap(w_exact, c_pl) {
                return true;
            }
            if we_priv || self.is_private(c_pl) || (we_direct && self.is_direct_slot_or_param(c_pl))
            {
                return false;
            }
            match write_kind {
                WriteKind::SeqWord(sw) => {
                    matches!(
                        (sw, word),
                        (SeqWord::Len, CarrierWord::Len | CarrierWord::GroupCap)
                            | (SeqWord::Cap, CarrierWord::Cap)
                    )
                }
                WriteKind::General => type_may_contain_carrier(self.m, w_ty),
            }
        };
        st.mem
            .carrier_words
            .retain(|(c_pl, word), _| !kills_carrier(c_pl, *word));
        st.mem
            .pending_grow
            .retain(|_, (c_pl, _)| !kills_carrier(c_pl, CarrierWord::Cap));
        if w_pl.root < self.b.slots.len() && self.slot_private[w_pl.root] {
            st.mem.slot_u64.remove(&w_pl.root);
        }
    }

    /// Forget every memory fact a run of unknown code may falsify: all but a private
    /// slot's.
    pub(super) fn forget_shared(&self, st: &mut State) {
        self.forget_shared_except_lengths(st, false);
    }

    fn forget_shared_except_lengths(&self, st: &mut State, keep_lengths: bool) {
        st.mem.cases.retain(|p, _| self.is_private(p));
        st.mem.case_vals.retain(|_, (p, _)| self.is_private(p));
        st.mem.carrier_words.retain(|(c_pl, word), _| {
            self.is_private(c_pl)
                || (keep_lengths && *word == CarrierWord::Len && self.is_direct_slot_or_param(c_pl))
        });
        st.mem.live.retain(|p| self.is_private(p));
        st.mem.meta_vals.retain(|_, p| self.is_private(p));
    }

    fn read_only_leaf(&self, call: &CallSite) -> bool {
        let Callee::Direct(id) = call.callee else {
            return false;
        };
        let Some(f) = self.m.functions.get(id.index()) else {
            return false;
        };
        let Some(b) = &f.body else { return false };
        let sig = &self.m.signatures[call.signature.index()];
        f.signature == call.signature
            && !f.pack_export
            && !f.versioned
            && !self.m.external_call_sites
            && !self.m.pack_module
            && sig.dest.is_none()
            && sig.params.len() <= 32
            && sig.params.iter().all(|p| {
                matches!(
                    p,
                    Param::Value(Ty::Scalar(_))
                        | Param::Address {
                            loan: Loan::View,
                            ..
                        }
                )
            })
            && b.insts.len() <= 128
            && b.calls.is_empty()
            && b.slots.is_empty()
            && b.insts.iter().all(|i| {
                matches!(
                    i,
                    Inst::StackCheck { .. }
                        | Inst::Step { .. }
                        | Inst::BuiltinUse { .. }
                        | Inst::Const { .. }
                        | Inst::Compare { .. }
                        | Inst::Binary { .. }
                        | Inst::IntArith { .. }
                        | Inst::Convert { .. }
                        | Inst::Pointer { .. }
                        | Inst::Address { .. }
                        | Inst::Read {
                            mode: ReadMode::Bits,
                            ..
                        }
                )
            })
    }

    pub(super) fn kill_call(&self, st: &mut State, call: &CallSite) {
        // On a backedge a read-only leaf cannot change a direct header.
        // Re-establish this from the actual body during pre-op replay.
        // All other shared facts and all unknown calls keep clause 2.
        self.forget_shared_except_lengths(st, self.preop && self.read_only_leaf(call));
        st.mem
            .pending_grow
            .retain(|_, (c_pl, _)| self.is_private(c_pl));

        // Clause 1: mut / take / dest address arguments also kill overlapping facts.
        let sig = &self.m.signatures[call.signature.index()];
        let args = call.args.get(&self.b.pools.args).unwrap_or_default();
        let skip = usize::from(matches!(call.callee, Callee::Closure(_)));
        let params = sig
            .dest
            .map(|ty| Param::Address {
                place: PlaceTy::Declared(ty),
                loan: Loan::Mut,
            })
            .into_iter()
            .chain(sig.params.iter().skip(skip).copied());
        for (a, p) in args.iter().zip(params) {
            if let (
                Arg::Address(addr),
                Param::Address {
                    loan: Loan::Mut | Loan::Take,
                    ..
                },
            ) = (*a, p)
            {
                self.kill_write(st, addr, WriteKind::General);
            }
        }
    }
}
