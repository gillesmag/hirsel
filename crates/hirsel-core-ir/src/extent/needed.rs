use super::{Loans, Point, escaping, provenance, slots_with};
use crate::*;

pub(super) fn preserve_guards(b: &Body, from: &[Vec<u32>], keep: &mut [bool]) {
    let conditions: std::collections::HashSet<_> = b
        .terminators
        .iter()
        .filter_map(|t| match t {
            Terminator::Branch { condition, .. } => Some(*condition),
            _ => None,
        })
        .collect();
    for inst in &b.insts {
        if let Inst::Read {
            result, address, ..
        } = inst
            && conditions.contains(result)
        {
            for &slot in &from[b.values.len() + address.index()] {
                if b.slots[slot as usize]
                    == PlaceTy::Value(Ty::Scalar(hirsel_core_layout::Scalar::Bool))
                {
                    keep[slot as usize] = true;
                }
            }
        }
    }
}

pub(super) fn needed_ranges(
    b: &Body,
    from: &[Vec<u32>],
    candidates: &[usize],
) -> Vec<Vec<(u32, u32, u32)>> {
    let n = candidates.len();
    let slots = slots_with(b, from);
    let nb = b.blocks.len();
    let words = n.div_ceil(64);
    let lens: Vec<u32> = b.blocks.iter().map(|blk| blk.insts.len).collect();
    let mut acc = vec![0u64; nb * words];
    let mut spans: Vec<Vec<(u32, u32, u32)>> = vec![vec![]; n];
    for (c, &s) in candidates.iter().enumerate() {
        let mut points: Vec<Point> = slots.lives[s]
            .iter()
            .chain(&slots.deads[s])
            .chain(&slots.uses[s])
            .copied()
            .collect();
        points.sort_unstable();
        for (bi, j) in points {
            acc[bi as usize * words + c / 64] |= 1 << (c % 64);
            match spans[c].last_mut() {
                Some(last) if last.0 == bi => last.2 = j,
                _ => spans[c].push((bi, j, j)),
            }
        }
    }
    let mut succ: Vec<Vec<usize>> = vec![vec![]; nb];
    for (bi, out) in succ.iter_mut().enumerate() {
        let code = b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
        out.extend(code.iter().filter_map(|i| i.fail(b)).map(|f| f.index()));
        out.extend(targets(b, bi));
        out.sort_unstable();
        out.dedup();
    }
    let mut before = vec![0u64; nb * words];
    let mut after = vec![0u64; nb * words];
    let mut changed = true;
    while changed {
        changed = false;
        for bi in 0..nb {
            for &t in &succ[bi] {
                for w in 0..words {
                    let into = before[bi * words + w] | acc[bi * words + w];
                    if into & !before[t * words + w] != 0 {
                        before[t * words + w] |= into;
                        changed = true;
                    }
                }
            }
        }
        for bi in (0..nb).rev() {
            for &t in &succ[bi] {
                for w in 0..words {
                    let into = after[t * words + w] | acc[t * words + w];
                    if into & !after[bi * words + w] != 0 {
                        after[bi * words + w] |= into;
                        changed = true;
                    }
                }
            }
        }
    }
    let mut ranges: Vec<Vec<(u32, u32, u32)>> = vec![vec![]; n];
    for bi in 0..nb {
        for w in 0..words {
            let (pre, post, here) = (
                before[bi * words + w],
                after[bi * words + w],
                acc[bi * words + w],
            );
            let mut live = (pre & post) | here;
            while live != 0 {
                let c = w * 64 + live.trailing_zeros() as usize;
                live &= live - 1;
                let bit = 1u64 << (c % 64);
                let span = (here & bit != 0).then(|| {
                    let i = spans[c].partition_point(|&(sb, _, _)| (sb as usize) < bi);
                    (spans[c][i].1, spans[c][i].2)
                });
                let lo = if pre & bit != 0 {
                    0
                } else {
                    span.map_or(0, |x| x.0)
                };
                let hi = if post & bit != 0 {
                    lens[bi]
                } else {
                    span.map_or(lens[bi], |x| x.1)
                };
                ranges[c].push((bi as u32, lo, hi));
            }
        }
    }
    ranges
}

fn ranges_meet(x: &[(u32, u32, u32)], y: &[(u32, u32, u32)]) -> bool {
    let (mut i, mut j) = (0, 0);
    while i < x.len() && j < y.len() {
        let ((xb, xf, xt), (yb, yf, yt)) = (x[i], y[j]);
        if xb < yb {
            i += 1;
        } else if yb < xb {
            j += 1;
        } else {
            if xf <= yt && yf <= xt {
                return true;
            }
            i += 1;
            j += 1;
        }
    }
    false
}

pub(super) fn anchored_views(b: &Body, signatures: &[Signature], from: &[Vec<u32>]) -> Vec<bool> {
    let mut out = vec![false; b.slots.len()];
    for site in &b.calls {
        let Some(g) = signatures.get(site.signature.index()) else {
            continue;
        };
        if g.dest.is_none() && !g.returns_pointer() {
            continue;
        }
        let args = site.args.get(&b.pools.args).unwrap_or_default();
        let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
        for (arg, param) in args[usize::from(g.dest.is_some())..]
            .iter()
            .zip(g.params.get(skip..).unwrap_or_default())
        {
            if let (
                Arg::Address(x),
                Param::Address {
                    loan: Loan::View, ..
                },
            ) = (*arg, param)
            {
                for &s in &from[b.values.len() + x.index()] {
                    out[s as usize] = true;
                }
            }
        }
    }
    out
}

pub(crate) fn slot_conflicts(
    b: &Body,
    signatures: &[Signature],
    slots: &[usize],
) -> Vec<Vec<bool>> {
    let from = provenance(b, signatures);
    let mut escapes = escaping(b, signatures, &from, Loans::Scoped, 0);
    preserve_fills(b, signatures, &from, &mut escapes);
    let anchored = anchored_views(b, signatures, &from);
    let ranges = needed_ranges(b, &from, slots);
    let open: Vec<bool> = slots.iter().map(|&s| !escapes[s] && !anchored[s]).collect();
    let n = slots.len();
    let mut out = vec![vec![false; n]; n];
    for i in 0..n {
        for j in i + 1..n {
            let meet = !open[i] || !open[j] || ranges_meet(&ranges[i], &ranges[j]);
            out[i][j] = meet;
            out[j][i] = meet;
        }
    }
    out
}

pub fn place_slots(
    b: &Body,
    signatures: &[Signature],
    base: u64,
    slots: &[(usize, u64, u64)],
) -> Vec<(usize, u64, u64)> {
    let ids: Vec<usize> = slots.iter().map(|p| p.0).collect();
    let conflicts = slot_conflicts(b, signatures, &ids);
    let round = |x: u64, a: u64| x.div_ceil(a) * a;
    let mut order: Vec<usize> = (0..slots.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(slots[i].1), i));
    let mut placed: Vec<(usize, u64, u64)> = vec![];
    for i in order {
        let (_, size, align) = slots[i];
        let mut off = round(base, align);
        while let Some(end) = placed
            .iter()
            .filter(|&&(j, o, e)| conflicts[i][j] && off < e && o < off + size.max(1))
            .map(|p| p.2)
            .max()
        {
            off = round(end, align);
        }
        placed.push((i, off, off + size));
    }
    placed
        .into_iter()
        .map(|(i, off, end)| (slots[i].0, off, end))
        .collect()
}

pub(super) fn preserve_fills(
    b: &Body,
    signatures: &[Signature],
    from: &[Vec<u32>],
    escapes: &mut [bool],
) {
    let k = b.slots.len();
    let n = b.values.len();
    let mut fill_slot = vec![false; k];
    let mark_name = |name: usize, escapes: &mut [bool], fill_slot: &mut [bool]| {
        for &slot in &from[name] {
            if (slot as usize) < k {
                escapes[slot as usize] = true;
                fill_slot[slot as usize] = true;
            }
        }
    };
    let mark_arg = |arg: Arg, escapes: &mut [bool], fill_slot: &mut [bool]| match arg {
        Arg::Value(v) => mark_name(v.index(), escapes, fill_slot),
        Arg::Address(a) => mark_name(n + a.index(), escapes, fill_slot),
    };
    for inst in &b.insts {
        match *inst {
            Inst::Carrier {
                to,
                kind:
                    CarrierKind::Slice { from: source, .. }
                    | CarrierKind::Column { from: source, .. }
                    | CarrierKind::MapGroups { from: source }
                    | CarrierKind::LocatorWindow { from: source }
                    | CarrierKind::FrozenView { from: source }
                    | CarrierKind::Frame {
                        storage: source, ..
                    },
            } => {
                mark_name(n + source.index(), escapes, &mut fill_slot);
                mark_name(n + to.index(), escapes, &mut fill_slot);
            }
            Inst::Carrier {
                to,
                kind: CarrierKind::Block { .. },
            } => {
                mark_name(n + to.index(), escapes, &mut fill_slot);
            }
            Inst::Copy {
                to,
                from: source,
                transfer: Transfer::Lend,
                ..
            } => {
                mark_name(n + source.index(), escapes, &mut fill_slot);
                mark_name(n + to.index(), escapes, &mut fill_slot);
            }
            Inst::Store { address, value } if matches!(b.values[value.index()], Ty::Ptr(_)) => {
                mark_name(n + address.index(), escapes, &mut fill_slot);
            }
            Inst::Call { call } => {
                let site = &b.calls[call.index()];
                let args = site.args.get(&b.pools.args).unwrap_or_default();
                if matches!(
                    site.callee,
                    Callee::Runtime(
                        RtOp::LocatorElement { .. }
                            | RtOp::LocatorField { .. }
                            | RtOp::LocatorStep { .. }
                            | RtOp::SeqIndexElement { .. }
                    )
                ) && let [Arg::Address(to), Arg::Address(source), ..] = args
                {
                    mark_name(n + source.index(), escapes, &mut fill_slot);
                    mark_name(n + to.index(), escapes, &mut fill_slot);
                }
                let Some(sig) = signatures.get(site.signature.index()) else {
                    continue;
                };
                if sig.anchors.is_empty() {
                    continue;
                }
                let dest = usize::from(sig.dest.is_some());
                let param_arg = |idx: u32| -> Option<Arg> {
                    match (site.callee, idx) {
                        (Callee::Closure(c), 0) => Some(Arg::Address(c)),
                        (Callee::Closure(_), idx) => args.get(dest + idx as usize - 1).copied(),
                        (_, idx) => args.get(dest + idx as usize).copied(),
                    }
                };
                for kept in &sig.anchors {
                    if let Some(src) = param_arg(kept.from.parameter()) {
                        mark_arg(src, escapes, &mut fill_slot);
                    }
                    let target = match kept.into {
                        Held::Input(_) => None,
                        Held::Param(idx) => param_arg(idx),
                        Held::Result if dest == 1 => args.first().copied(),
                        Held::Result => None,
                    };
                    if let Some(dst) = target {
                        mark_arg(dst, escapes, &mut fill_slot);
                    }
                }
            }
            _ => {}
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for inst in &b.insts {
            let (to, source) = match *inst {
                Inst::Copy {
                    to,
                    from: source,
                    transfer: Transfer::Plain | Transfer::Move,
                    ..
                }
                | Inst::Move {
                    to, from: source, ..
                } => (to, source),
                _ => continue,
            };
            if from[n + source.index()]
                .iter()
                .any(|&s| (s as usize) < k && fill_slot[s as usize])
            {
                for &s in &from[n + to.index()] {
                    if (s as usize) < k && !fill_slot[s as usize] {
                        fill_slot[s as usize] = true;
                        escapes[s as usize] = true;
                        changed = true;
                    }
                }
            }
        }
    }
}

pub(super) fn targets(b: &Body, bi: usize) -> Vec<usize> {
    let edge = |e: &EdgeId| b.edges[e.index()].target.index();
    match &b.terminators[bi] {
        Terminator::Jump(e) => vec![edge(e)],
        Terminator::Branch { yes, no, .. } => vec![edge(yes), edge(no)],
        Terminator::Switch {
            arms, otherwise, ..
        } => arms
            .get(&b.pools.arms)
            .unwrap_or_default()
            .iter()
            .map(|a| edge(&a.edge))
            .chain([edge(otherwise)])
            .collect(),
        Terminator::Raise { cleanup, .. } => cleanup.iter().map(|c| c.index()).collect(),
        Terminator::Return(_) | Terminator::Propagate | Terminator::Unreachable => vec![],
    }
}
