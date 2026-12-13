//! Fact verification for addresses, copies, carriers, and storage accesses (COREIR-POINTER-PROVENANCE §4.3).

use super::*;

impl<'a> Analysis<'a> {
    /// Whether `inst` carries a length precondition the element ledger needs (§2.7).
    pub(super) fn length_bound(&self, inst: &Inst) -> bool {
        match *inst {
            Inst::SeqPush { .. } | Inst::SeqPop { .. } | Inst::SeqTruncate { .. } => true,
            Inst::Carrier { to, kind } => {
                self.addr_storage[to.index()].owner && checked_install(kind)
            }
            Inst::Copy {
                from,
                len: CopyLen::Elements(_),
                transfer: Transfer::Move,
                ..
            } => self.addr_storage[from.index()].elem,
            _ => false,
        }
    }

    /// Whether the facts at `inst` prove its length precondition (`length_bound`).
    pub(super) fn proves_length(&self, st: &State, inst: &Inst) -> bool {
        let words = |carrier: AddressId, w| {
            st.mem
                .carrier_words
                .get(&(self.exact_pl[carrier.index()].clone(), w))
                .into_iter()
                .flatten()
                .copied()
        };
        match *inst {
            Inst::SeqPush { carrier, .. } => words(carrier, CarrierWord::Len)
                .any(|l| words(carrier, CarrierWord::Cap).any(|c| st.val.proves_lt(l, c))),
            Inst::SeqPop { carrier, .. } => {
                words(carrier, CarrierWord::Len).any(|l| st.val.proves_lt(Term::Const(0), l))
            }
            Inst::SeqTruncate { carrier, to, .. } => {
                let to = self.term_of(to);
                st.val.proves_le(to, Term::Const(0))
                    || words(carrier, CarrierWord::Len).any(|l| st.val.proves_le(to, l))
            }
            Inst::Carrier { kind, .. } => match kind {
                CarrierKind::Block { len, .. } | CarrierKind::Frame { len, .. } => {
                    st.val.proves_le(self.term_of(len), Term::Const(0))
                }
                CarrierKind::Static { len, .. } => len == 0,
                _ => false,
            },
            Inst::Copy {
                len: CopyLen::Elements(n),
                ..
            } => st.val.proves_le(self.term_of(n), Term::Const(0)),
            _ => true,
        }
    }

    pub(super) fn verify_inst(&self, bi: usize, st: &State, inst: &Inst) -> Result<(), Error> {
        self.verify_static_writes(bi, st, inst)?;
        self.verify_access(bi, st, inst).map_err(Error::Invalid)
    }

    fn verify_access(&self, bi: usize, st: &State, inst: &Inst) -> Result<(), String> {
        match *inst {
            Inst::Address { address, .. } => self.verify_address(bi, st, address),
            Inst::Copy { to, from, len, .. } | Inst::Move { to, from, len } => {
                self.verify_copy(bi, st, to, from, len)
            }
            Inst::SeqPush {
                carrier: x,
                from: y,
            }
            | Inst::SeqPop { carrier: x, to: y }
            | Inst::Exchange { a: x, b: y } => {
                self.check_addr_access(bi, st, x)?;
                self.check_addr_access(bi, st, y)
            }
            Inst::Store { address, value } => {
                self.check_addr_access(bi, st, address)?;
                self.verify_len_store(bi, st, address, value)
            }
            Inst::Read { address, .. }
            | Inst::Pointer { address, .. }
            | Inst::Drop { address, .. }
            | Inst::Case { address, .. }
            | Inst::SetCase { address, .. }
            | Inst::SeqTruncate {
                carrier: address, ..
            }
            | Inst::Closure { to: address, .. }
            | Inst::Grow {
                carrier: address, ..
            }
            | Inst::PromoteFrame { carrier: address } => self.check_addr_access(bi, st, address),
            Inst::Carrier { to, kind } => self.verify_carrier(bi, st, to, kind),
            Inst::Alloc {
                place: AllocPlace::LentFrame(_),
                kind: AllocKind::Own { ref edge },
                size: AllocSize::Capacity(capacity),
                ..
            } => self.verify_lent_frame(bi, st, edge, capacity),
            Inst::Alloc { .. } => Err(format!("b{bi}: lent frame alloc requires seq capacity")),
            Inst::PutLanes { to, vector, count } => {
                self.verify_put_lanes(bi, st, to, vector, count)
            }
            Inst::Simd {
                result,
                op: SimdOp::From | SimdOp::Lanes,
                first,
                ..
            } => self.verify_simd_load(bi, st, result, first),
            Inst::Call { call } => {
                let site = &self.b.calls[call.index()];
                if let Callee::Closure(a) = site.callee {
                    self.check_addr_access(bi, st, a)?;
                }
                for arg in site.args.get(&self.b.pools.args).unwrap_or_default() {
                    if let Arg::Address(a) = *arg {
                        self.check_addr_access(bi, st, a)?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The runtime links a lent frame's 24-byte entry at `round8(capacity × stride)`
    /// inside the slot `alloc_size` checks for FRAME_LIST_BYTES + link bytes.
    fn verify_lent_frame(
        &self,
        bi: usize,
        st: &State,
        edge: &FieldTy,
        capacity: ValueId,
    ) -> Result<(), String> {
        let FieldTy::Seq(elem) = edge else {
            return Err(format!("b{bi}: lent frame alloc requires seq storage"));
        };
        let stride = hirsel_core_layout::field_size(&self.m.types, self.recipes, elem).0;
        let frame_cap = hirsel_core_layout::FRAME_LIST_BYTES
            .checked_div(stride)
            .unwrap_or(u64::MAX);
        need(
            st.val
                .proves_le(self.term_of(capacity), Term::Const(frame_cap)),
            || {
                format!(
                    "b{bi}: lent frame capacity v{} exceeds frame capacity {frame_cap}",
                    capacity.0
                )
            },
        )
    }

    /// The words an access into `carrier`'s storage may be proven below: its length,
    /// and its capacity unless its elements own (`[len, cap)` holds no live one, §3.5).
    fn element_bounds<'s>(
        &self,
        st: &'s State,
        carrier: &Pl,
        owning: bool,
    ) -> impl Iterator<Item = Term> + 's {
        let lens = st
            .mem
            .carrier_words
            .get(&(carrier.clone(), CarrierWord::Len))
            .into_iter()
            .flatten()
            .copied();
        let caps = (!owning)
            .then(|| {
                st.mem
                    .carrier_words
                    .get(&(carrier.clone(), CarrierWord::Cap))
            })
            .flatten()
            .into_iter()
            .flatten()
            .copied();
        lens.chain(caps)
    }

    fn check_storage_single(
        &self,
        bi: usize,
        st: &State,
        addr: AddressId,
        acc: &StorageAccess,
    ) -> Result<(), String> {
        match acc {
            StorageAccess::Index {
                carrier,
                idx,
                owning,
            } => {
                let t = self.term_of(*idx);
                let ok = self
                    .element_bounds(st, carrier, *owning)
                    .any(|bound| st.val.proves_lt(t, bound))
                    || self
                        .element_bounds(st, carrier, *owning)
                        .any(|bound| st.val.proves_lt_by_chain(t, bound));
                need(ok, || {
                    format!(
                        "b{bi}: a{}: storage index v{} not proven below carrier length or capacity",
                        addr.0, idx.0
                    )
                })
            }
            StorageAccess::MapHeader { carrier, idx } => {
                let t = self.term_of(*idx);
                need(st.val.proves_lt(t, Term::Const(4)), || {
                    format!(
                        "b{bi}: a{}: map header index v{} not proven below 4",
                        addr.0, idx.0
                    )
                })?;
                let nonzero_cap = st
                    .mem
                    .carrier_words
                    .get(&(carrier.clone(), CarrierWord::Cap))
                    .into_iter()
                    .flatten()
                    .any(|&cap| {
                        st.val.proves_lt(Term::Const(0), cap) || st.val.has_ne(cap, Term::Const(0))
                    });
                need(nonzero_cap, || {
                    format!(
                        "b{bi}: a{}: map header access requires nonzero map capacity",
                        addr.0
                    )
                })
            }
            StorageAccess::Byte {
                carrier,
                off,
                width,
            } => {
                let Some(width) = *width else {
                    return Err(format!(
                        "b{bi}: a{}: byte step v{} into storage has no fixed access width",
                        addr.0, off.0
                    ));
                };
                let t = self.term_of(*off);
                let ok = self
                    .element_bounds(st, carrier, false)
                    .any(|bound| self.byte_within(&st.val, t, width, bound));
                need(ok, || {
                    format!(
                        "b{bi}: a{}: byte step v{} (size {width}) not proven within carrier length or capacity",
                        addr.0, off.0
                    )
                })
            }
            StorageAccess::MapGroups {
                carrier,
                off,
                width,
            } => {
                let Some(width) = *width else {
                    return Err(format!(
                        "b{bi}: a{}: byte step v{} into map groups has no fixed access width",
                        addr.0, off.0
                    ));
                };
                let t = self.term_of(*off);
                let ok = self
                    .group_bounds(st, carrier)
                    .any(|bound| st.val.proves_range_in(t, Term::Const(width), bound));
                need(ok, || {
                    format!(
                        "b{bi}: a{}: map group byte step v{} (size {width}) not proven within a map_groups view of the map's capacity",
                        addr.0, off.0
                    )
                })
            }
            StorageAccess::DirectMapGroups => Err(format!(
                "b{bi}: a{}: map index groups are reached only by a byte step",
                addr.0
            )),
        }
    }

    /// The lengths of the `map_groups` views made at a capacity the map `carrier`'s
    /// capacity word still holds: each is the byte count of its group region.
    fn group_bounds<'s>(&self, st: &'s State, carrier: &Pl) -> impl Iterator<Item = Term> + 's {
        let caps = st
            .mem
            .carrier_words
            .get(&(carrier.clone(), CarrierWord::Cap));
        let words = &st.mem.carrier_words;
        words
            .iter()
            .filter(move |((_, w), made)| {
                *w == CarrierWord::GroupCap && caps.is_some_and(|c| !made.is_disjoint(c))
            })
            .filter_map(move |((view, _), _)| words.get(&(view.clone(), CarrierWord::Len)))
            .flatten()
            .copied()
    }

    fn check_storage_range(
        &self,
        bi: usize,
        st: &State,
        addr: AddressId,
        acc: &StorageAccess,
        len: Term,
    ) -> Result<(), String> {
        match acc {
            StorageAccess::Index {
                carrier,
                idx,
                owning,
            } => {
                let t = self.term_of(*idx);
                let ok = (st.val.canon(len) == Term::Const(0)
                    && (st.val.canon(t) == Term::Const(0)
                        || self
                            .element_bounds(st, carrier, *owning)
                            .any(|bound| st.val.proves_le(t, bound))))
                    || self
                        .element_bounds(st, carrier, *owning)
                        .any(|bound| st.val.proves_range_in(t, len, bound));
                need(ok, || {
                    format!(
                        "b{bi}: a{}: storage element range from v{} not proven within carrier length or capacity",
                        addr.0, idx.0
                    )
                })
            }
            StorageAccess::Byte { carrier, off, .. } => {
                let t = self.term_of(*off);
                let ok = (st.val.canon(len) == Term::Const(0)
                    && (st.val.canon(t) == Term::Const(0)
                        || self
                            .element_bounds(st, carrier, false)
                            .any(|bound| st.val.proves_le(t, bound))))
                    || self
                        .element_bounds(st, carrier, false)
                        .any(|bound| st.val.proves_range_in(t, len, bound));
                need(ok, || {
                    format!(
                        "b{bi}: a{}: storage byte range from v{} not proven within carrier length or capacity",
                        addr.0, off.0
                    )
                })
            }
            StorageAccess::MapHeader { .. } => Err(format!(
                "b{bi}: a{}: ranged copy not allowed on map header region",
                addr.0
            )),
            StorageAccess::MapGroups { .. } | StorageAccess::DirectMapGroups => Err(format!(
                "b{bi}: a{}: ranged copy not allowed on map groups region",
                addr.0
            )),
        }
    }

    fn check_addr_access(&self, bi: usize, st: &State, addr: AddressId) -> Result<(), String> {
        let st_acc = &self.addr_storage[addr.index()];
        for acc in &st_acc.prefix {
            self.check_storage_single(bi, st, addr, acc)?;
        }
        if let Some(ref trailing) = st_acc.trailing {
            self.check_storage_single(bi, st, addr, trailing)?;
        }
        Ok(())
    }

    fn verify_len_store(
        &self,
        bi: usize,
        st: &State,
        address: AddressId,
        value: ValueId,
    ) -> Result<(), String> {
        let info = &self.b.addresses[address.index()];
        let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
        if !matches!(steps.last(), Some(Step::Seq(SeqWord::Len))) {
            return Ok(());
        }
        let val = self.term_of(value);
        if st.val.canon(val) == Term::Const(0) {
            return Ok(());
        }
        let c_pl = carrier_prefix(&self.exact_pl[address.index()]);
        let ok = self
            .element_bounds(st, &c_pl, false)
            .any(|bound| st.val.proves_le(val, bound));
        need(ok, || {
            format!(
                "b{bi}: a{}: store to carrier len v{} not proven within capacity or length",
                address.0, value.0
            )
        })
    }

    fn verify_carrier(
        &self,
        bi: usize,
        st: &State,
        to: AddressId,
        kind: CarrierKind,
    ) -> Result<(), String> {
        self.check_addr_access(bi, st, to)?;
        match kind {
            CarrierKind::Empty
            | CarrierKind::MapStrongEmpty
            | CarrierKind::Static { .. }
            | CarrierKind::StaticLocator { .. }
            | CarrierKind::StaticComputed { .. }
            | CarrierKind::DescriptorIdentity { .. }
            | CarrierKind::DescriptorRevision { .. } => Ok(()),
            CarrierKind::Column { from, .. }
            | CarrierKind::MapGroups { from }
            | CarrierKind::LocatorWindow { from }
            | CarrierKind::FrozenView { from } => self.check_addr_access(bi, st, from),
            CarrierKind::Block {
                block,
                len,
                capacity,
            } => {
                let len_t = self.term_of(len);
                let cap_t = self.term_of(capacity);
                if let Some(&(req_len, cap_res)) = self.static_string_res.get(&block.0) {
                    need(st.val.proves_le(len_t, req_len), || {
                        format!(
                            "b{bi}: a{}: carrier block len v{} exceeds static string length",
                            to.0, len.0
                        )
                    })?;
                    need(
                        capacity == cap_res || st.val.proves_le(cap_t, req_len),
                        || {
                            format!(
                                "b{bi}: a{}: carrier block capacity v{} exceeds static string length",
                                to.0, capacity.0
                            )
                        },
                    )?;
                    return Ok(());
                }
                need(st.val.non_null.contains(&block.0), || {
                    format!(
                        "b{bi}: a{}: carrier block v{} not proven non-null",
                        to.0, block.0
                    )
                })?;
                need(st.val.proves_le(len_t, cap_t), || {
                    format!(
                        "b{bi}: a{}: carrier block len v{} not proven <= capacity v{}",
                        to.0, len.0, capacity.0
                    )
                })?;
                let Some(&alloc_cap) = st.val.alloc_bound.get(&block.0) else {
                    return Err(format!(
                        "b{bi}: a{}: carrier block v{} has no known allocation bound",
                        to.0, block.0
                    ));
                };
                need(st.val.proves_le(cap_t, alloc_cap), || {
                    format!(
                        "b{bi}: a{}: carrier block capacity v{} exceeds allocated bound",
                        to.0, capacity.0
                    )
                })
            }
            CarrierKind::Slice { from, lo, hi } => {
                self.check_addr_access(bi, st, from)?;
                let lo_t = self.term_of(lo);
                let hi_t = self.term_of(hi);
                need(st.val.proves_le(lo_t, hi_t), || {
                    format!(
                        "b{bi}: a{}: carrier slice lo v{} not proven <= hi v{}",
                        to.0, lo.0, hi.0
                    )
                })?;
                if st.val.canon(hi_t) == Term::Const(0) {
                    return Ok(());
                }
                let from_at = places::unwrap(self.m, self.ats[from.index()].at.clone());
                if let At::Array(_, arr_len) = from_at {
                    return need(st.val.proves_le(hi_t, Term::Const(arr_len)), || {
                        format!(
                            "b{bi}: a{}: carrier slice hi v{} exceeds array length {arr_len}",
                            to.0, hi.0
                        )
                    });
                }
                let from_pl = &self.exact_pl[from.index()];
                let ok = st
                    .mem
                    .carrier_words
                    .get(&(from_pl.clone(), CarrierWord::Len))
                    .into_iter()
                    .flatten()
                    .any(|&bound| st.val.proves_le(hi_t, bound));
                need(ok, || {
                    format!(
                        "b{bi}: a{}: carrier slice hi v{} not proven <= source carrier len",
                        to.0, hi.0
                    )
                })
            }
            CarrierKind::Frame {
                storage,
                len,
                capacity,
            } => {
                self.check_addr_access(bi, st, storage)?;
                let len_t = self.term_of(len);
                let cap_t = self.term_of(capacity);
                need(st.val.proves_le(len_t, cap_t), || {
                    format!(
                        "b{bi}: a{}: carrier frame len v{} not proven <= capacity v{}",
                        to.0, len.0, capacity.0
                    )
                })?;
                let to_at = places::unwrap(self.m, self.ats[to.index()].at.clone());
                let At::Field(FieldTy::Seq(elem)) = to_at else {
                    return Err(format!(
                        "b{bi}: a{}: carrier frame requires seq target",
                        to.0
                    ));
                };
                let stride = hirsel_core_layout::field_size(&self.m.types, self.recipes, &elem).0;
                let frame_cap = if stride == 0 {
                    u64::MAX
                } else {
                    hirsel_core_layout::FRAME_LIST_BYTES / stride
                };
                need(st.val.proves_le(cap_t, Term::Const(frame_cap)), || {
                    format!(
                        "b{bi}: a{}: carrier frame capacity v{} exceeds frame capacity {frame_cap}",
                        to.0, capacity.0
                    )
                })
            }
        }
    }

    fn verify_put_lanes(
        &self,
        bi: usize,
        st: &State,
        to: AddressId,
        vector: ValueId,
        count: ValueId,
    ) -> Result<(), String> {
        let Ty::Vector(vshape) = self.b.values[vector.index()] else {
            return Ok(());
        };
        let count_t = self.term_of(count);
        let lane_bytes = vshape.lane().size();
        let k_lanes_opt = if lane_bytes == 1 {
            Some(count_t)
        } else if let Term::Const(k) = st.val.canon(count_t)
            && k.is_multiple_of(lane_bytes)
        {
            Some(Term::Const(k / lane_bytes))
        } else if let Some((x, mul)) = self.mul_const[count.index()]
            && mul == lane_bytes
        {
            Some(self.term_of(x))
        } else {
            None
        };
        let within_vec = st.val.proves_le(count_t, Term::Const(vshape.size()))
            || k_lanes_opt.is_some_and(|kl| st.val.proves_le(kl, Term::Const(vshape.lanes())));
        need(within_vec, || {
            format!(
                "b{bi}: a{}: put_lanes count v{} exceeds vector byte size {}",
                to.0,
                count.0,
                vshape.size()
            )
        })?;
        let st_acc = &self.addr_storage[to.index()];
        for acc in &st_acc.prefix {
            self.check_storage_single(bi, st, to, acc)?;
        }
        if let Some(ref trailing) = st_acc.trailing {
            match trailing {
                StorageAccess::Byte { .. } => {
                    return self.check_storage_range(bi, st, to, trailing, count_t);
                }
                StorageAccess::Index { .. } => {
                    let lane_bytes = vshape.lane().size();
                    let k_lanes = if lane_bytes == 1 {
                        Some(count_t)
                    } else if let Term::Const(k) = st.val.canon(count_t)
                        && k.is_multiple_of(lane_bytes)
                    {
                        Some(Term::Const(k / lane_bytes))
                    } else if let Some((x, mul)) = self.mul_const[count.index()]
                        && mul == lane_bytes
                    {
                        Some(self.term_of(x))
                    } else {
                        None
                    };
                    let Some(k_lanes) = k_lanes else {
                        return Err(format!(
                            "b{bi}: a{}: put_lanes byte count v{} is not a proven multiple of lane size {lane_bytes}",
                            to.0, count.0
                        ));
                    };
                    return self.check_storage_range(bi, st, to, trailing, k_lanes);
                }
                _ => return self.check_storage_single(bi, st, to, trailing),
            }
        }
        if let Some((idx, arr_len)) = self.inline_array_index(to) {
            let lane_bytes = vshape.lane().size();
            let k_lanes = if lane_bytes == 1 {
                Some(count_t)
            } else if let Term::Const(k) = st.val.canon(count_t)
                && k.is_multiple_of(lane_bytes)
            {
                Some(Term::Const(k / lane_bytes))
            } else if let Some((x, mul)) = self.mul_const[count.index()]
                && mul == lane_bytes
            {
                Some(self.term_of(x))
            } else {
                None
            };
            let Some(k_lanes) = k_lanes else {
                return Err(format!(
                    "b{bi}: a{}: put_lanes byte count v{} is not a proven multiple of lane size {lane_bytes}",
                    to.0, count.0
                ));
            };
            return need(
                st.val
                    .proves_range_in(self.term_of(idx), k_lanes, Term::Const(arr_len)),
                || {
                    format!(
                        "b{bi}: a{}: put_lanes exceeds inline array length {arr_len}",
                        to.0
                    )
                },
            );
        }
        if let Some((start, bound)) = self.fixed_byte_extent(st, to) {
            need(
                st.val.proves_range_in(start, count_t, Term::Const(bound)),
                || format!("b{bi}: a{}: put_lanes exceeds fixed place", to.0),
            )?;
        }
        Ok(())
    }

    fn verify_simd_load(
        &self,
        bi: usize,
        st: &State,
        result: ValueId,
        first: ValueId,
    ) -> Result<(), String> {
        let Ty::Vector(vshape) = self.b.values[result.index()] else {
            return Ok(());
        };
        if let Some(a) = self.ptr_source[first.index()] {
            let st_acc = &self.addr_storage[a.index()];
            for acc in &st_acc.prefix {
                self.check_storage_single(bi, st, a, acc)?;
            }
            if let Some(ref trailing) = st_acc.trailing {
                return match trailing {
                    StorageAccess::Index { .. } => {
                        self.check_storage_range(bi, st, a, trailing, Term::Const(vshape.lanes()))
                    }
                    StorageAccess::Byte { .. } => {
                        self.check_storage_range(bi, st, a, trailing, Term::Const(vshape.size()))
                    }
                    _ => self.check_storage_single(bi, st, a, trailing),
                };
            }
            if let Some((idx, arr_len)) = self.inline_array_index(a) {
                return need(
                    st.val.proves_range_in(
                        self.term_of(idx),
                        Term::Const(vshape.lanes()),
                        Term::Const(arr_len),
                    ),
                    || {
                        format!(
                            "b{bi}: a{}: simd load exceeds inline array length {arr_len}",
                            a.0
                        )
                    },
                );
            }
            if let Some((start, bound)) = self.fixed_byte_extent(st, a) {
                return need(
                    st.val
                        .proves_range_in(start, Term::Const(vshape.size()), Term::Const(bound)),
                    || format!("b{bi}: a{}: simd load exceeds fixed place", a.0),
                );
            }
        } else if let Ty::Ptr(pt) = self.b.values[first.index()]
            && let Pointee::Place(p) = self.m.pointees[pt.index()]
        {
            let sz = place_fixed_size(self.m, self.recipes, p).unwrap_or(0);
            need(sz >= vshape.size(), || {
                format!(
                    "b{bi}: v{}: simd load requires {} bytes, pointer place has {sz}",
                    first.0,
                    vshape.size()
                )
            })?;
        }
        Ok(())
    }

    pub(super) fn verify_address(
        &self,
        bi: usize,
        st: &State,
        addr: AddressId,
    ) -> Result<(), String> {
        let info = &self.b.addresses[addr.index()];
        let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
        if steps.is_empty() {
            return Ok(());
        }
        // Check non-trailing storage accesses on the prefix of `addr`.
        for acc in &self.addr_storage[addr.index()].prefix {
            self.check_storage_single(bi, st, addr, acc)?;
        }
        // Reconstruct prefix `At` and `Pl` as we walk `addr`'s own steps.
        let mut at = match info.base {
            AddressBase::Slot(s) => Some(places::stated(self.m, self.b.slots[s.index()])),
            AddressBase::Address(x) => Some(self.ats[x.index()].at.clone()),
            AddressBase::Value(v) => match self.b.values[v.index()] {
                Ty::Ptr(pt) => pointee_at(self.m, pt),
                _ => None,
            },
        };
        let mut pl = match info.base {
            AddressBase::Slot(s) => Pl {
                root: s.index(),
                steps: Vec::new(),
                cut: false,
            },
            AddressBase::Address(x) => self.exact_pl[x.index()].clone(),
            AddressBase::Value(v) => base_value_pl(self.b, self.ats, v, &self.exact_pl),
        };
        let counted_start = match info.base {
            AddressBase::Address(x) => self.ats[x.index()].counted.len(),
            _ => 0,
        };
        let mut deref_i = counted_start;

        for (si, s) in steps.iter().enumerate() {
            let Some(cur_at) = at.take() else { break };
            match *s {
                Step::CaseField { case, field: f } => {
                    // A one-case row has no other case whose layout `case_field 0`
                    // could misread, so `Case(P, 0)` holds wherever it is typed.
                    let row = match &cur_at {
                        At::Declared(t) => Some(*t),
                        _ => None,
                    };
                    let only_case =
                        case == 0 && row.is_some_and(|t| self.variant_cases[t.index()] == Some(1));
                    let ok = only_case || st.mem.cases.get(&pl).is_some_and(|&(_, k)| k == case);
                    need(ok, || {
                        format!(
                            "b{bi}: a{}: case_field {case} where the case is not known",
                            addr.0
                        )
                    })?;
                    let At::Declared(t) = cur_at else {
                        return Ok(());
                    };
                    let field = &self.m.types[t.index()].fields(Some(case)).unwrap()[f as usize];
                    at = Some(places::field_at(self.m, &field.ty));
                    exact_step(&mut pl, s, Some(&self.init_consts));
                }
                Step::Index(idx) => {
                    match cur_at {
                        At::Storage(FieldTy::Seq(e)) => {
                            at = Some(places::field_at(self.m, &e));
                        }
                        At::StorageRegion {
                            form: FieldTy::Columns(ref row),
                            region,
                        } => {
                            let cols = hirsel_core_layout::columns(&self.m.types, row);
                            at = cols
                                .get(region as usize)
                                .map(|col| places::field_at(self.m, col));
                        }
                        At::StorageRegion {
                            form: FieldTy::Map(k, v),
                            region: 0,
                        } => {
                            at = Some(At::MapEntry(*k, *v));
                        }
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 1,
                        } => {
                            at = Some(At::Value(Ty::Scalar(Scalar::U64)));
                        }
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 2,
                        } => {
                            at = Some(At::Value(Ty::Scalar(Scalar::U8)));
                        }
                        other => {
                            if let At::Array(e, len) = places::unwrap(self.m, other) {
                                need(
                                    st.val.proves_lt(self.term_of(idx), Term::Const(len)),
                                    || {
                                        format!(
                                            "b{bi}: a{}: index v{} not proven below inline array length {len}",
                                            addr.0, idx.0
                                        )
                                    },
                                )?;
                                at = Some(places::field_at(self.m, &e));
                            }
                        }
                    }
                    exact_step(&mut pl, s, Some(&self.init_consts));
                }
                Step::Byte(off) => {
                    match &cur_at {
                        At::Storage(_) | At::StorageRegion { .. } => {
                            at = Some(places::stated(self.m, info.ty));
                        }
                        At::Static(d) => {
                            let Some(Static::Bytes { bytes, .. }) = self.m.statics.get(d.index())
                            else {
                                return Err(format!(
                                    "b{bi}: a{}: byte step into a computed static",
                                    addr.0
                                ));
                            };
                            let Some(access) = place_fixed_size(self.m, self.recipes, info.ty)
                            else {
                                return Err(format!(
                                    "b{bi}: a{}: byte step into a static has no fixed width",
                                    addr.0
                                ));
                            };
                            let bound = bytes.len() as u64;
                            need(
                                st.val.proves_range_in(
                                    self.term_of(off),
                                    Term::Const(access),
                                    Term::Const(bound),
                                ),
                                || {
                                    format!(
                                        "b{bi}: a{}: byte step v{} exceeds static d{} ({bound} bytes)",
                                        addr.0, off.0, d.0
                                    )
                                },
                            )?;
                            at = Some(places::stated(self.m, info.ty));
                        }
                        At::Descriptor(_) => {
                            return Err(format!("b{bi}: a{}: byte step into a descriptor", addr.0));
                        }
                        _ => {
                            let Some(access) = place_fixed_size(self.m, self.recipes, info.ty)
                            else {
                                return Err(format!(
                                    "b{bi}: a{}: byte step into non-fixed place",
                                    addr.0
                                ));
                            };
                            let uw = places::unwrap(self.m, cur_at.clone());
                            if let At::Array(FieldTy::Scalar(Scalar::U8), len) = uw
                                && si + 1 == steps.len()
                            {
                                need(
                                    st.val.proves_range_in(
                                        self.term_of(off),
                                        Term::Const(access),
                                        Term::Const(len),
                                    ),
                                    || {
                                        format!(
                                            "b{bi}: a{}: byte step v{} not proven within inline byte array length {len}",
                                            addr.0, off.0
                                        )
                                    },
                                )?;
                            } else {
                                let Some(k) =
                                    self.init_consts[off.index()].or_else(|| st.val.const_u64(off))
                                else {
                                    return Err(format!(
                                        "b{bi}: a{}: byte step v{} on fixed place is not a constant offset",
                                        addr.0, off.0
                                    ));
                                };
                                let end = k.checked_add(access).ok_or_else(|| {
                                    format!("b{bi}: a{}: byte offset overflow", addr.0)
                                })?;
                                need(
                                    plain_bytes_only(self.m, self.recipes, &cur_at, k, end),
                                    || {
                                        format!(
                                            "b{bi}: a{}: byte step [{k}..{end}) touches non-plain or out-of-bounds bytes",
                                            addr.0
                                        )
                                    },
                                )?;
                            }
                            at = Some(places::stated(self.m, info.ty));
                        }
                    }
                    exact_step(&mut pl, s, Some(&self.init_consts));
                }
                Step::Deref => {
                    let node = self.ats[addr.index()]
                        .counted
                        .get(deref_i)
                        .copied()
                        .flatten()
                        .map_or(0, |t| t.0 + 1);
                    deref_i += 1;
                    at = deref_at(self.m, cur_at);
                    enter(&mut pl, node);
                }
                Step::Field(f) => {
                    // As `build_pl`: a carrier wrapper's sole field is the wrapper.
                    let transparent = f == 0
                        && (matches!(cur_at, At::Declared(t) if is_sole_carrier_wrapper(self.m, t))
                            || matches!(
                                cur_at,
                                At::Field(FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))
                            ));
                    at = field_step_at(self.m, cur_at, f);
                    if !transparent {
                        exact_step(&mut pl, s, Some(&self.init_consts));
                    }
                }
                Step::Element(_) => {
                    if let At::Array(e, _) = cur_at {
                        at = Some(places::field_at(self.m, &e));
                    }
                    exact_step(&mut pl, s, Some(&self.init_consts));
                }
                Step::Seq(_) => {
                    at = Some(places::stated(self.m, info.ty));
                    exact_step(&mut pl, s, Some(&self.init_consts));
                }
            }
        }
        Ok(())
    }

    pub(super) fn verify_copy(
        &self,
        bi: usize,
        st: &State,
        to: AddressId,
        from: AddressId,
        len: CopyLen,
    ) -> Result<(), String> {
        match len {
            CopyLen::Whole => {
                self.check_addr_access(bi, st, to)?;
                self.check_addr_access(bi, st, from)
            }
            CopyLen::Elements(n) => {
                for a in [to, from] {
                    let st_acc = &self.addr_storage[a.index()];
                    for acc in &st_acc.prefix {
                        self.check_storage_single(bi, st, a, acc)?;
                    }
                    if let Some(ref trailing) = st_acc.trailing {
                        self.check_storage_range(bi, st, a, trailing, self.term_of(n))?;
                    } else if let Some((idx, arr_len)) = self.inline_array_index(a) {
                        let ok = st.val.const_u64(n) == Some(0)
                            || st.val.proves_range_in(
                                self.term_of(idx),
                                self.term_of(n),
                                Term::Const(arr_len),
                            );
                        need(ok, || {
                            format!(
                                "b{bi}: copy elements v{} on a{} exceeds inline array length {arr_len}",
                                n.0, a.0
                            )
                        })?;
                    }
                }
                Ok(())
            }
            CopyLen::Bytes(n) => {
                for a in [to, from] {
                    let st_acc = &self.addr_storage[a.index()];
                    for acc in &st_acc.prefix {
                        self.check_storage_single(bi, st, a, acc)?;
                    }
                    if let Some(ref trailing) = st_acc.trailing {
                        self.check_storage_range(bi, st, a, trailing, self.term_of(n))?;
                    } else if let Some((start, bound)) = self.fixed_byte_extent(st, a) {
                        need(
                            st.val
                                .proves_range_in(start, self.term_of(n), Term::Const(bound)),
                            || format!("b{bi}: a{}: copy longer than its place", a.0),
                        )?;
                    }
                }
                Ok(())
            }
        }
    }

    pub(super) fn inline_array_index(&self, a: AddressId) -> Option<(ValueId, u64)> {
        let info = &self.b.addresses[a.index()];
        let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
        let (&Step::Index(idx), prefix) = steps.split_last()? else {
            return None;
        };
        let mut at = match info.base {
            AddressBase::Slot(s) => places::stated(self.m, self.b.slots[s.index()]),
            AddressBase::Address(x) => self.ats[x.index()].at.clone(),
            AddressBase::Value(v) => match self.b.values[v.index()] {
                Ty::Ptr(pt) => pointee_at(self.m, pt)?,
                _ => return None,
            },
        };
        for s in prefix {
            at = match *s {
                Step::Deref => deref_at(self.m, at)?,
                Step::Field(f) => field_step_at(self.m, at, f)?,
                Step::CaseField { case, field: f } => {
                    let At::Declared(t) = at else { return None };
                    let field = &self.m.types[t.index()].fields(Some(case))?[f as usize];
                    places::field_at(self.m, &field.ty)
                }
                Step::Element(_) => {
                    let At::Array(e, _) = at else { return None };
                    places::field_at(self.m, &e)
                }
                Step::Index(_) => {
                    let At::Array(e, _) = places::unwrap(self.m, at) else {
                        return None;
                    };
                    places::field_at(self.m, &e)
                }
                _ => return None,
            };
        }
        match places::unwrap(self.m, at) {
            At::Array(_, len) => Some((idx, len)),
            _ => None,
        }
    }
}
