use super::*;
use crate::wf::{RefusalKind, refuse};

fn static_place(pl: &Pl) -> std::borrow::Cow<'_, Pl> {
    match pl.steps.iter().position(|&(k, ..)| k == 8) {
        Some(i) => std::borrow::Cow::Owned(Pl {
            root: pl.root,
            steps: pl.steps[..i].to_vec(),
            cut: true,
        }),
        None => std::borrow::Cow::Borrowed(pl),
    }
}

fn may_reach(t: &Pl, c: &Pl) -> bool {
    if t.root != c.root {
        return false;
    }
    let agree = t.steps.iter().zip(&c.steps).all(|(&x, &y)| {
        let ((k, s, e), (l, u, f)) = (x, y);
        x == y || (matches!((k, l), (3 | 4, 3 | 4)) && s < f && u < e)
    });
    agree && (c.steps.len() >= t.steps.len() || c.cut)
}

fn within(outer: &Pl, inner: &Pl) -> bool {
    !outer.cut && outer.root == inner.root && inner.steps.starts_with(&outer.steps)
}

impl<'a> Analysis<'a> {
    fn tainted(&self, st: &State, pl: &Pl) -> bool {
        st.mem.static_carriers.keys().any(|t| may_reach(t, pl))
    }

    fn mark_static(st: &mut State, place: Pl, strict: bool) {
        let taint = st.mem.static_carriers.entry(place).or_insert(Taint {
            grown: None,
            strict,
        });
        taint.grown = None;
        taint.strict |= strict;
    }

    pub(super) fn step_static(&self, st: &mut State, inst: &Inst) {
        match *inst {
            Inst::Carrier { to, kind } => {
                let c = static_place(&self.exact_pl[to.index()]);
                let from_static = match kind {
                    CarrierKind::Static { .. }
                    | CarrierKind::StaticComputed { .. }
                    | CarrierKind::DescriptorIdentity { .. }
                    | CarrierKind::DescriptorRevision { .. } => Some(false),
                    CarrierKind::Block {
                        block, capacity, ..
                    } => self
                        .static_string_res
                        .get(&block.0)
                        .map(|&(_, cap)| cap != capacity),
                    CarrierKind::MapGroups { .. } | CarrierKind::LocatorWindow { .. } => Some(true),
                    CarrierKind::Slice { from, .. }
                    | CarrierKind::Column { from, .. }
                    | CarrierKind::FrozenView { from } => self
                        .tainted(st, &static_place(&self.exact_pl[from.index()]))
                        .then_some(true),
                    _ => None,
                };
                st.mem.static_carriers.retain(|k, _| !within(&c, k));
                if let Some(strict) = from_static {
                    Self::mark_static(st, c.into_owned(), strict);
                }
            }
            Inst::Copy { to, from, len, .. } | Inst::Move { to, from, len } => {
                let places = if len == CopyLen::Whole {
                    &self.exact_pl
                } else {
                    &self.addr_pl
                };
                let to_pl = static_place(&places[to.index()]);
                let from_pl = static_place(&places[from.index()]);
                let from_ty = self.b.addresses[from.index()].ty;
                let mut made: Vec<(Pl, bool)> = Vec::new();
                for (t, taint) in &st.mem.static_carriers {
                    if within(&from_pl, t) {
                        let mut moved = (*to_pl).clone();
                        if !moved.cut {
                            moved
                                .steps
                                .extend_from_slice(&t.steps[from_pl.steps.len()..]);
                        }
                        moved.cut |= t.cut;
                        made.push((moved, taint.strict));
                    } else if may_reach(t, &from_pl) && type_may_contain_carrier(self.m, from_ty) {
                        made.push(((*to_pl).clone(), true));
                    }
                }
                if matches!(len, CopyLen::Whole) {
                    st.mem.static_carriers.retain(|k, _| !within(&to_pl, k));
                }
                for (g, strict) in made {
                    Self::mark_static(st, g, strict);
                }
            }
            Inst::Grow {
                result, carrier, ..
            } => {
                let c = &self.exact_pl[carrier.index()];
                if !c.cut
                    && let Some(o) = st.mem.static_carriers.get_mut(c)
                {
                    o.grown = Some(result.0);
                }
            }
            _ => {}
        }
    }

    fn within_capacity(&self, st: &State, acc: &StorageAccess, range: Option<Term>) -> bool {
        let (carrier, start, len) = match *acc {
            StorageAccess::Index {
                ref carrier, idx, ..
            } => (carrier, idx, range.unwrap_or(Term::Const(1))),
            StorageAccess::Byte {
                ref carrier,
                off,
                width,
            } => match (range, width) {
                (Some(r), _) => (carrier, off, r),
                (None, Some(w)) => (carrier, off, Term::Const(w)),
                (None, None) => return false,
            },
            StorageAccess::MapHeader { .. }
            | StorageAccess::MapGroups { .. }
            | StorageAccess::DirectMapGroups => return false,
        };
        let start = self.term_of(start);
        let caps = st
            .mem
            .carrier_words
            .get(&(carrier.clone(), CarrierWord::Cap));
        caps.into_iter()
            .flatten()
            .any(|&cap| st.val.proves_range_in(start, len, cap))
    }

    pub(super) fn verify_static_writes(
        &self,
        bi: usize,
        st: &State,
        inst: &Inst,
    ) -> Result<(), Error> {
        if st.mem.static_carriers.is_empty() {
            return Ok(());
        }
        let mut written: Vec<(AddressId, Option<Term>)> = Vec::new();
        match *inst {
            Inst::Copy { to: a, len, .. } | Inst::Move { to: a, len, .. } => {
                let range = match len {
                    CopyLen::Whole => None,
                    CopyLen::Elements(n) | CopyLen::Bytes(n) => Some(self.term_of(n)),
                };
                written.push((a, range));
            }
            Inst::PutLanes { to: a, count, .. } => written.push((a, Some(self.term_of(count)))),
            Inst::Store { address: a, .. }
            | Inst::SetCase { address: a, .. }
            | Inst::Closure { to: a, .. }
            | Inst::Drop { address: a, .. }
            | Inst::Grow { carrier: a, .. }
            | Inst::Carrier { to: a, .. }
            | Inst::PromoteFrame { carrier: a }
            | Inst::SeqPush { carrier: a, .. }
            | Inst::SeqTruncate { carrier: a, .. } => written.push((a, None)),
            Inst::SeqPop { carrier: a, to: b } | Inst::Exchange { a, b } => {
                written.push((a, None));
                written.push((b, None));
            }
            Inst::Call { call } => {
                let site = &self.b.calls[call.index()];
                let args = site.args.get(&self.b.pools.args).unwrap_or_default();
                if site.callee == Callee::Runtime(RtOp::ZeroBytes) {
                    if let Some(&Arg::Value(base)) = args.get(1)
                        && let Some(a) = self.ptr_source[base.index()]
                    {
                        written.push((a, None));
                    }
                }
                let sig = &self.m.signatures[site.signature.index()];
                let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                let params = sig
                    .dest
                    .map(|ty| Param::Address {
                        place: PlaceTy::Declared(ty),
                        loan: Loan::Mut,
                    })
                    .into_iter()
                    .chain(sig.params.iter().skip(skip).copied());
                for (arg, p) in args.iter().zip(params) {
                    if let (
                        Arg::Address(a),
                        Param::Address {
                            loan: Loan::Mut | Loan::Take,
                            ..
                        },
                    ) = (*arg, p)
                    {
                        written.push((a, None));
                    }
                }
            }
            _ => {}
        }
        for (a, range) in written {
            let acc = &self.addr_storage[a.index()];
            let ranged = acc.trailing.iter().map(|s| (s, range));
            let mut all = acc.prefix.iter().map(|s| (s, None)).chain(ranged);
            let hit = all.any(|(s, range)| {
                let carrier = match s {
                    StorageAccess::Index { carrier, .. }
                    | StorageAccess::MapHeader { carrier, .. }
                    | StorageAccess::Byte { carrier, .. }
                    | StorageAccess::MapGroups { carrier, .. } => carrier,
                    StorageAccess::DirectMapGroups => return false,
                };
                let place = static_place(carrier);
                st.mem.static_carriers.iter().any(|(t, taint)| {
                    let strict = taint.strict || t != place.as_ref() || place.cut;
                    may_reach(t, &place) && (strict || !self.within_capacity(st, s, range))
                })
            });
            refuse(!hit, RefusalKind::WriteThroughShared, || {
                format!("a{}: writes read-only carrier storage", a.0)
            })
            .map_err(|r| Error::Own(r.in_block(bi)))?;
        }
        Ok(())
    }
}
