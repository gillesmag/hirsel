use super::*;

pub(in crate::wf) fn wanted(
    m: &Module,
    sig: &Signature,
    b: &Body,
    views: &[bool],
    modes: &Modes,
    ats: &[crate::wf::places::Walked],
) -> bool {
    let output = sig.dest.is_some()
        || sig.params.iter().any(|p| {
            matches!(
                p,
                Param::Address {
                    loan: Loan::Mut,
                    ..
                }
            )
        });
    modes.buffers.contains(&true)
        || views.iter().any(|&v| v)
        || b.values.iter().any(|t| counted(m, t))
        || b.insts.iter().any(|i| match *i {
            Inst::Pointer { .. } => true,
            Inst::Copy { .. } | Inst::Move { .. } if output => true,
            Inst::Call { call }
                if matches!(
                    b.calls[call.index()].callee,
                    Callee::Runtime(
                        RtOp::LocatorElement { .. }
                            | RtOp::LocatorField { .. }
                            | RtOp::LocatorStep { .. }
                            | RtOp::SeqIndexElement { .. }
                    )
                ) =>
            {
                true
            }
            Inst::Call { call } => !m.signatures[b.calls[call.index()].signature.index()]
                .anchors
                .is_empty(),
            Inst::Store { address, value } => carried::stored_owner(modes, b, address, value),
            Inst::Read { result, mode, .. } => {
                mode == ReadMode::Bits && matches!(b.values[result.index()], Ty::Ptr(_))
            }
            Inst::Carrier {
                to,
                kind: CarrierKind::Block { block, .. },
            } => modes.region_installs.contains_key(&(to, block)) || view_install(modes, to, block),
            _ => false,
        })
        || ats.iter().any(|w| w.access.shared || w.view)
        || b.insts.iter().any(|i| {
            matches!(
                i,
                Inst::Copy {
                    transfer: Transfer::Lend,
                    ..
                } | Inst::Carrier {
                    kind: CarrierKind::Slice { .. }
                        | CarrierKind::Column { .. }
                        | CarrierKind::MapGroups { .. }
                        | CarrierKind::LocatorWindow { .. }
                        | CarrierKind::FrozenView { .. },
                    ..
                }
            )
        })
}

pub(super) fn record_edges(
    b: &Body,
    through_of: &[Vec<u32>],
    bits: &HashMap<Id, u32>,
    unwraps: &HashMap<usize, usize>,
    st: &mut Stale,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    for (e, edge) in b.edges.iter().enumerate() {
        let mut moves = Vec::new();
        for (a, p) in ptr_args(b, edge) {
            let (a, p) = (a.index(), p.index());
            if st.bit[p] != NONE {
                moves.push((st.bit[a], NONE, st.bit[p], 0));
            }
            for (w, vs) in through_of.iter().enumerate() {
                let w = w as u32;
                if !vs.contains(&(p as u32)) {
                    continue;
                }
                if let Some(&to) = bits.get(&Id::Through(p as u32, w)) {
                    let from = bits.get(&Id::Through(a as u32, w)).copied();
                    moves.push((from.unwrap_or(NONE), NONE, to, 0));
                }
            }
            if st.node[p] != NONE {
                moves.push((st.node[a], NONE, st.node[p], 1));
            }
        }
        if !moves.is_empty() {
            scratch.allocation::<Move>(moves.len() + 1)?;
            st.edges.insert(e, (Vec::new(), moves));
        }
    }
    for t in &b.terminators {
        if let Terminator::Branch { condition, yes, .. } = *t
            && let Some(&h) = unwraps.get(&condition.index())
            && st.node[h] != NONE
        {
            scratch.allocation::<u32>(1)?;
            st.edges.entry(yes.index()).or_default().0.push(st.node[h]);
        }
    }
    Ok(())
}
