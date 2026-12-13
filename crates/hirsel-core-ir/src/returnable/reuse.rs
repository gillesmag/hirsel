use super::*;
use std::collections::{BTreeSet, VecDeque};

fn is_owned_block_ptr(pointees: &[Pointee], ty: Ty) -> bool {
    matches!(
        ty,
        Ty::Ptr(pt)
            if matches!(
                pointees.get(pt.index()),
                Some(Pointee::Node(_) | Pointee::Storage(_) | Pointee::Token(TokenKind::Region))
            )
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StoreFact {
    Uninit,
    Unique(usize, ValueId),
    InitUnknown,
}

impl StoreFact {
    fn meet(self, other: Self) -> Self {
        match (self, other) {
            (Self::Uninit, _) | (_, Self::Uninit) => Self::Uninit,
            (Self::Unique(k1, v1), Self::Unique(k2, v2)) if k1 == k2 && v1 == v2 => {
                Self::Unique(k1, v1)
            }
            _ => Self::InitUnknown,
        }
    }
}

#[derive(Clone, Copy)]
struct ReadSite {
    slot: usize,
    block: usize,
    inst_idx: usize,
    result: ValueId,
}

struct Cfg {
    preds: Vec<Vec<usize>>,
    rpo: Vec<usize>,
    rpo_pos: Vec<usize>,
    reachable: Vec<bool>,
    idom: Vec<usize>,
    dom_tin: Vec<usize>,
    dom_tout: Vec<usize>,
    dom_depth: Vec<usize>,
}

impl Cfg {
    fn build(body: &Body) -> Self {
        let nb = body.blocks.len();
        let mut succs = vec![Vec::<usize>::new(); nb];
        let mut preds = vec![Vec::<usize>::new(); nb];
        for bi in 0..nb {
            let mut out = Vec::new();
            for inst in body.blocks[bi].insts.get(&body.insts).unwrap_or_default() {
                if let Some(f) = inst.fail(body) {
                    out.push(f.index());
                }
            }
            terminator_targets(body, bi, &mut out);
            out.sort_unstable();
            out.dedup();
            for t in out {
                if t == 0 {
                    continue;
                }
                succs[bi].push(t);
                preds[t].push(bi);
            }
        }
        let mut reachable = vec![false; nb];
        let mut postorder = Vec::with_capacity(nb);
        if nb > 0 {
            let mut stack = vec![(0usize, 0usize)];
            reachable[0] = true;
            while let Some((u, idx)) = stack.last_mut() {
                let u = *u;
                if *idx < succs[u].len() {
                    let v = succs[u][*idx];
                    *idx += 1;
                    if !reachable[v] {
                        reachable[v] = true;
                        stack.push((v, 0));
                    }
                } else {
                    postorder.push(u);
                    stack.pop();
                }
            }
        }
        postorder.reverse();
        let rpo = postorder;
        let mut rpo_pos = vec![usize::MAX; nb];
        for (pos, &b) in rpo.iter().enumerate() {
            rpo_pos[b] = pos;
        }
        let mut idom = vec![usize::MAX; nb];
        if nb > 0 {
            idom[0] = 0;
        }
        let intersect = |idom: &[usize], mut a: usize, mut b: usize| -> usize {
            while a != b {
                while rpo_pos[a] > rpo_pos[b] {
                    a = idom[a];
                }
                while rpo_pos[b] > rpo_pos[a] {
                    b = idom[b];
                }
            }
            a
        };
        loop {
            let mut changed = false;
            for &b in rpo.iter().skip(1) {
                let mut new_idom = usize::MAX;
                for &p in &preds[b] {
                    if idom[p] == usize::MAX {
                        continue;
                    }
                    new_idom = if new_idom == usize::MAX {
                        p
                    } else {
                        intersect(&idom, p, new_idom)
                    };
                }
                if new_idom != usize::MAX && idom[b] != new_idom {
                    idom[b] = new_idom;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut children = vec![Vec::<usize>::new(); nb];
        for &b in rpo.iter().skip(1) {
            if idom[b] != usize::MAX {
                children[idom[b]].push(b);
            }
        }
        let mut dom_tin = vec![usize::MAX; nb];
        let mut dom_tout = vec![0usize; nb];
        let mut dom_depth = vec![0usize; nb];
        if nb > 0 {
            let mut timer = 0usize;
            let mut stack = vec![(0usize, 0usize)];
            dom_tin[0] = 0;
            timer += 1;
            while let Some((u, idx)) = stack.last_mut() {
                let u = *u;
                if *idx < children[u].len() {
                    let c = children[u][*idx];
                    *idx += 1;
                    dom_depth[c] = dom_depth[u] + 1;
                    dom_tin[c] = timer;
                    timer += 1;
                    stack.push((c, 0));
                } else {
                    dom_tout[u] = timer;
                    stack.pop();
                }
            }
        }
        Self {
            preds,
            rpo,
            rpo_pos,
            reachable,
            idom,
            dom_tin,
            dom_tout,
            dom_depth,
        }
    }

    fn dominates(&self, a: usize, b: usize) -> bool {
        self.dom_tin[a] != usize::MAX
            && self.dom_tin[b] != usize::MAX
            && self.dom_tin[a] <= self.dom_tin[b]
            && self.dom_tout[b] <= self.dom_tout[a]
    }

    fn lca(&self, mut a: usize, mut b: usize) -> usize {
        while a != b {
            while self.rpo_pos[a] > self.rpo_pos[b] {
                a = self.idom[a];
            }
            while self.rpo_pos[b] > self.rpo_pos[a] {
                b = self.idom[b];
            }
        }
        a
    }
}

fn terminator_targets(body: &Body, bi: usize, out: &mut Vec<usize>) {
    match &body.terminators[bi] {
        Terminator::Jump(e) => out.push(body.edges[e.index()].target.index()),
        Terminator::Branch { yes, no, .. } => {
            out.push(body.edges[yes.index()].target.index());
            out.push(body.edges[no.index()].target.index());
        }
        Terminator::Switch {
            arms, otherwise, ..
        } => {
            for arm in arms.get(&body.pools.arms).unwrap_or_default() {
                out.push(body.edges[arm.edge.index()].target.index());
            }
            out.push(body.edges[otherwise.index()].target.index());
        }
        Terminator::Raise {
            cleanup: Some(c), ..
        } => out.push(c.index()),
        _ => {}
    }
}

fn def_blocks(body: &Body) -> Vec<usize> {
    let nv = body.values.len();
    let mut def = vec![usize::MAX; nv];
    for (bi, block) in body.blocks.iter().enumerate() {
        for &p in block.params.get(&body.pools.values).unwrap_or_default() {
            def[p.index()] = bi;
        }
        for inst in block.insts.get(&body.insts).unwrap_or_default() {
            crate::extent::visit_operands(
                body,
                inst,
                |_| {},
                |d| {
                    if d < nv {
                        def[d] = bi;
                    }
                },
            );
        }
    }
    def
}

fn resolve(map: &HashMap<ValueId, ValueId>, mut v: ValueId) -> ValueId {
    while let Some(&w) = map.get(&v) {
        v = w;
    }
    v
}

fn rewrite_and_compact(
    body: &mut Body,
    replace: &HashMap<ValueId, ValueId>,
    deleted: &BTreeSet<usize>,
    hoisted: &BTreeMap<usize, Vec<Inst>>,
) {
    if !replace.is_empty() {
        uses::rewrite_values(body, |v| resolve(replace, v));
    }
    if deleted.is_empty() && hoisted.is_empty() {
        return;
    }
    let mut dead_values = vec![false; body.values.len()];
    let mut new_insts = Vec::with_capacity(body.insts.len() + hoisted.len());
    let mut new_anchors = Vec::with_capacity(body.inst_anchors.len() + hoisted.len());
    for bi in 0..body.blocks.len() {
        let start = new_insts.len() as u32;
        if let Some(extra) = hoisted.get(&bi) {
            for inst in extra {
                new_insts.push(inst.clone());
                new_anchors.push(None);
            }
        }
        let range = body.blocks[bi].insts;
        let old_start = range.start as usize;
        let old_end = old_start + range.len as usize;
        for k in old_start..old_end {
            if deleted.contains(&k) {
                if let Inst::Read { result, .. } = body.insts[k] {
                    dead_values[result.index()] = true;
                }
                continue;
            }
            new_insts.push(body.insts[k].clone());
            new_anchors.push(body.inst_anchors.get(k).copied().flatten());
        }
        let len = new_insts.len() as u32 - start;
        body.blocks[bi].insts = PoolRange::new(start, len);
    }
    body.insts = new_insts;
    body.inst_anchors = new_anchors;
    uses::compact_values(body, &dead_values);
}

/// Pointer values that reach `Inst::Store { value, .. }` (directly, through
/// `Inst::Pointer` chains, or through block-parameter edges). Forwarding a
/// parameter-derived pointer into a `Read` of such a value would expose a
/// `BorrowEscape` when storing into a promoted frame slot or park cell.
fn ptr_reaches_store(body: &Body) -> Vec<bool> {
    let nv = body.values.len();
    let mut reaches = vec![false; nv];
    for inst in &body.insts {
        if let Inst::Store { value, .. } = *inst
            && matches!(body.values[value.index()], Ty::Ptr(_))
        {
            reaches[value.index()] = true;
        }
    }
    let mut addr_base_val: Vec<Option<ValueId>> = vec![None; body.addresses.len()];
    for (ai, info) in body.addresses.iter().enumerate() {
        addr_base_val[ai] = match info.base {
            AddressBase::Value(v) => Some(v),
            AddressBase::Address(x) => addr_base_val[x.index()],
            AddressBase::Slot(_) => None,
        };
    }
    loop {
        let mut changed = false;
        for edge in &body.edges {
            let args = edge.args.get(&body.pools.values).unwrap_or_default();
            let params = body.blocks[edge.target.index()]
                .params
                .get(&body.pools.values)
                .unwrap_or_default();
            for (&a, &p) in args.iter().zip(params) {
                if reaches[p.index()] && !reaches[a.index()] {
                    reaches[a.index()] = true;
                    changed = true;
                }
            }
        }
        for inst in &body.insts {
            if let Inst::Pointer { result, address } = *inst
                && reaches[result.index()]
                && let Some(v) = addr_base_val[address.index()]
                && !reaches[v.index()]
            {
                reaches[v.index()] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    reaches
}

fn pass_must_store(
    body: &mut Body,
    slot_of: &HashMap<AddressId, usize>,
    m: usize,
) -> Vec<Vec<bool>> {
    let nb = body.blocks.len();
    let def_block = def_blocks(body);
    let mut in_store: Vec<Option<Vec<StoreFact>>> = vec![None; nb];
    in_store[0] = Some(vec![StoreFact::Uninit; m]);
    let mut queue = VecDeque::new();
    let mut queued = vec![false; nb];
    queue.push_back(0usize);
    queued[0] = true;

    let propagate = |target: usize,
                     cur: &[StoreFact],
                     in_store: &mut [Option<Vec<StoreFact>>],
                     queue: &mut VecDeque<usize>,
                     queued: &mut [bool]| {
        if target == 0 {
            return;
        }
        let adjusted = |s: usize| match cur[s] {
            StoreFact::Unique(_, v) if def_block[v.index()] == target => StoreFact::InitUnknown,
            other => other,
        };
        let changed = match &mut in_store[target] {
            None => {
                in_store[target] = Some((0..m).map(adjusted).collect());
                true
            }
            Some(existing) => {
                let mut diff = false;
                for (s, slot) in existing.iter_mut().enumerate() {
                    let next = slot.meet(adjusted(s));
                    if *slot != next {
                        *slot = next;
                        diff = true;
                    }
                }
                diff
            }
        };
        if changed && !queued[target] {
            queued[target] = true;
            queue.push_back(target);
        }
    };

    let mut targets = Vec::new();
    while let Some(bi) = queue.pop_front() {
        queued[bi] = false;
        let Some(mut cur) = in_store[bi].clone() else {
            continue;
        };
        let range = body.blocks[bi].insts;
        let first = range.start as usize;
        for (j, inst) in range
            .get(&body.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let Some(f) = inst.fail(body) {
                propagate(f.index(), &cur, &mut in_store, &mut queue, &mut queued);
            }
            if let Inst::Store { address, value } = *inst
                && let Some(&s) = slot_of.get(&address)
            {
                cur[s] = StoreFact::Unique(first + j, value);
            }
        }
        targets.clear();
        terminator_targets(body, bi, &mut targets);
        for &t in &targets {
            propagate(t, &cur, &mut in_store, &mut queue, &mut queued);
        }
    }

    let must_init: Vec<Vec<bool>> = in_store
        .iter()
        .map(|st| match st {
            Some(facts) => facts.iter().map(|&f| f != StoreFact::Uninit).collect(),
            None => vec![false; m],
        })
        .collect();

    let ptr_stored = ptr_reaches_store(body);
    let mut replace = HashMap::new();
    let mut deleted = BTreeSet::new();
    for (bi, state) in in_store.into_iter().enumerate() {
        let Some(mut cur) = state else { continue };
        if body.parked_returns.contains(&BlockId(bi as u32)) {
            continue;
        }
        let range = body.blocks[bi].insts;
        let first = range.start as usize;
        for (j, inst) in range
            .get(&body.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            match *inst {
                Inst::Store { address, value } => {
                    if let Some(&s) = slot_of.get(&address) {
                        cur[s] = StoreFact::Unique(first + j, value);
                    }
                }
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits,
                } => {
                    if let Some(&s) = slot_of.get(&address)
                        && let StoreFact::Unique(_, val) = cur[s]
                        && !ptr_stored[result.index()]
                    {
                        replace.insert(result, val);
                        deleted.insert(first + j);
                    }
                }
                _ => {}
            }
        }
    }
    rewrite_and_compact(body, &replace, &deleted, &BTreeMap::new());
    must_init
}

fn collect_reads(
    body: &Body,
    slot_of: &HashMap<AddressId, usize>,
    reachable: &[bool],
) -> Vec<ReadSite> {
    let mut reads = Vec::new();
    for (bi, block) in body.blocks.iter().enumerate() {
        if !reachable[bi] || body.parked_returns.contains(&BlockId(bi as u32)) {
            continue;
        }
        let first = block.insts.start as usize;
        for (j, inst) in block
            .insts
            .get(&body.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let Inst::Read {
                result,
                address,
                mode: ReadMode::Bits,
            } = *inst
                && let Some(&slot) = slot_of.get(&address)
            {
                reads.push(ReadSite {
                    slot,
                    block: bi,
                    inst_idx: first + j,
                    result,
                });
            }
        }
    }
    reads
}

fn pass_avail_reads(body: &mut Body, slot_of: &HashMap<AddressId, usize>, m: usize, cfg: &Cfg) {
    let all_reads = collect_reads(body, slot_of, &cfg.reachable);
    let mut counts = vec![0usize; m];
    for r in &all_reads {
        counts[r.slot] += 1;
    }
    let reads: Vec<ReadSite> = all_reads
        .into_iter()
        .filter(|r| counts[r.slot] >= 2)
        .collect();
    if reads.is_empty() {
        return;
    }
    let nr = reads.len();
    let words = nr.div_ceil(64);
    let mut read_at: HashMap<usize, usize> = HashMap::with_capacity(nr);
    let mut slot_mask = vec![vec![0u64; words]; m];
    let mut block_mask = vec![vec![0u64; words]; body.blocks.len()];
    for (rid, r) in reads.iter().enumerate() {
        read_at.insert(r.inst_idx, rid);
        slot_mask[r.slot][rid / 64] |= 1u64 << (rid % 64);
        block_mask[r.block][rid / 64] |= 1u64 << (rid % 64);
    }

    let nb = body.blocks.len();
    let mut in_avail: Vec<Option<Vec<u64>>> = vec![None; nb];
    in_avail[0] = Some(vec![0u64; words]);
    let mut queue = VecDeque::new();
    let mut queued = vec![false; nb];
    queue.push_back(0usize);
    queued[0] = true;

    let propagate = |target: usize,
                     cur: &[u64],
                     in_avail: &mut [Option<Vec<u64>>],
                     queue: &mut VecDeque<usize>,
                     queued: &mut [bool]| {
        if target == 0 {
            return;
        }
        let bmask = &block_mask[target];
        let changed = match &mut in_avail[target] {
            None => {
                in_avail[target] = Some(cur.iter().zip(bmask).map(|(&c, &bm)| c & !bm).collect());
                true
            }
            Some(existing) => {
                let mut diff = false;
                for ((slot, &c), &bm) in existing.iter_mut().zip(cur).zip(bmask) {
                    let next = *slot & (c & !bm);
                    if *slot != next {
                        *slot = next;
                        diff = true;
                    }
                }
                diff
            }
        };
        if changed && !queued[target] {
            queued[target] = true;
            queue.push_back(target);
        }
    };

    let mut targets = Vec::new();
    while let Some(bi) = queue.pop_front() {
        queued[bi] = false;
        let Some(mut cur) = in_avail[bi].clone() else {
            continue;
        };
        let range = body.blocks[bi].insts;
        let first = range.start as usize;
        for (j, inst) in range
            .get(&body.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let Some(f) = inst.fail(body) {
                propagate(f.index(), &cur, &mut in_avail, &mut queue, &mut queued);
            }
            let k = first + j;
            if let Inst::Store { address, .. } = *inst
                && let Some(&s) = slot_of.get(&address)
            {
                for (w, &sm) in cur.iter_mut().zip(&slot_mask[s]) {
                    *w &= !sm;
                }
            } else if let Some(&rid) = read_at.get(&k) {
                cur[rid / 64] |= 1u64 << (rid % 64);
            }
        }
        targets.clear();
        terminator_targets(body, bi, &mut targets);
        for &t in &targets {
            propagate(t, &cur, &mut in_avail, &mut queue, &mut queued);
        }
    }

    let mut replace = HashMap::new();
    let mut deleted = BTreeSet::new();
    for &bi in &cfg.rpo {
        let Some(mut cur) = in_avail[bi].clone() else {
            continue;
        };
        let range = body.blocks[bi].insts;
        let first = range.start as usize;
        for (j, inst) in range
            .get(&body.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            let k = first + j;
            if let Inst::Store { address, .. } = *inst
                && let Some(&s) = slot_of.get(&address)
            {
                for (w, &sm) in cur.iter_mut().zip(&slot_mask[s]) {
                    *w &= !sm;
                }
            } else if let Some(&rid) = read_at.get(&k) {
                let s = reads[rid].slot;
                let mut found = None;
                for (wi, (&c, &sm)) in cur.iter().zip(&slot_mask[s]).enumerate() {
                    let mut bits = c & sm;
                    if wi == rid / 64 {
                        bits &= !(1u64 << (rid % 64));
                    }
                    if bits != 0 {
                        found = Some(wi * 64 + bits.trailing_zeros() as usize);
                        break;
                    }
                }
                if let Some(dom_rid) = found {
                    let target_val = resolve(&replace, reads[dom_rid].result);
                    replace.insert(reads[rid].result, target_val);
                    deleted.insert(k);
                }
                cur[rid / 64] |= 1u64 << (rid % 64);
            }
        }
    }
    rewrite_and_compact(body, &replace, &deleted, &BTreeMap::new());
}

fn hoist_lca_reads(
    body: &mut Body,
    homes: &[AddressId],
    slot_of: &HashMap<AddressId, usize>,
    must_init: &[Vec<bool>],
    cfg: &Cfg,
) -> bool {
    let m = homes.len();
    let reads = collect_reads(body, slot_of, &cfg.reachable);
    let mut by_slot: Vec<Vec<ReadSite>> = vec![Vec::new(); m];
    for r in reads {
        by_slot[r.slot].push(r);
    }
    let nb = body.blocks.len();
    let mut hoisted: BTreeMap<usize, Vec<Inst>> = BTreeMap::new();
    let mut targets = Vec::new();
    let mut queue = VecDeque::new();
    let mut queued = vec![false; nb];

    for (s, slot_reads) in by_slot.iter().enumerate() {
        let mut read_blocks: Vec<usize> = slot_reads.iter().map(|r| r.block).collect();
        read_blocks.sort_unstable_by_key(|&b| cfg.dom_tin[b]);
        read_blocks.dedup();
        if read_blocks.len() < 2 {
            continue;
        }
        let mut candidates: Vec<usize> = read_blocks
            .windows(2)
            .map(|w| cfg.lca(w[0], w[1]))
            .filter(|&l| l != 0 && must_init[l][s])
            .collect();
        candidates
            .sort_unstable_by(|&a, &b| cfg.dom_depth[b].cmp(&cfg.dom_depth[a]).then(a.cmp(&b)));
        candidates.dedup();
        if candidates.is_empty() {
            continue;
        }
        let home = homes[s];
        let mut covered = vec![false; slot_reads.len()];
        let read_idx_at: HashMap<usize, usize> = slot_reads
            .iter()
            .enumerate()
            .map(|(i, r)| (r.inst_idx, i))
            .collect();

        for &cand in &candidates {
            let mut survives: Vec<Option<bool>> = vec![None; nb];
            survives[cand] = Some(true);
            queue.clear();
            queued.fill(false);
            queue.push_back(cand);
            queued[cand] = true;

            let prop = |t: usize,
                        val: bool,
                        survives: &mut [Option<bool>],
                        queue: &mut VecDeque<usize>,
                        queued: &mut [bool]| {
                if t == 0 || t == cand || !cfg.dominates(cand, t) {
                    return;
                }
                let next_val = val && cfg.preds[t].iter().all(|&p| cfg.dominates(cand, p));
                let changed = match survives[t] {
                    None => {
                        survives[t] = Some(next_val);
                        true
                    }
                    Some(old) => {
                        let merged = old && next_val;
                        survives[t] = Some(merged);
                        merged != old
                    }
                };
                if changed && !queued[t] {
                    queued[t] = true;
                    queue.push_back(t);
                }
            };

            while let Some(bi) = queue.pop_front() {
                queued[bi] = false;
                let mut cur = survives[bi].unwrap_or(false);
                let range = body.blocks[bi].insts;
                for inst in range.get(&body.insts).unwrap_or_default() {
                    if let Some(f) = inst.fail(body) {
                        prop(f.index(), cur, &mut survives, &mut queue, &mut queued);
                    }
                    if let Inst::Store { address, .. } = *inst
                        && address == home
                    {
                        cur = false;
                    }
                }
                targets.clear();
                terminator_targets(body, bi, &mut targets);
                for &t in &targets {
                    prop(t, cur, &mut survives, &mut queue, &mut queued);
                }
            }

            let mut newly_covered = Vec::new();
            for (bi, state) in survives.into_iter().enumerate() {
                if state != Some(true) {
                    continue;
                }
                let mut cur = true;
                let range = body.blocks[bi].insts;
                let first = range.start as usize;
                for (j, inst) in range
                    .get(&body.insts)
                    .unwrap_or_default()
                    .iter()
                    .enumerate()
                {
                    let k = first + j;
                    if let Inst::Store { address, .. } = *inst
                        && address == home
                    {
                        cur = false;
                    } else if cur
                        && let Some(&ri) = read_idx_at.get(&k)
                        && !covered[ri]
                    {
                        newly_covered.push(ri);
                    }
                }
            }
            if newly_covered.len() >= 2 {
                let PlaceTy::Value(ty) = body.addresses[home.index()].ty else {
                    continue;
                };
                body.values.push(ty);
                let result = ValueId(body.values.len() as u32 - 1);
                hoisted.entry(cand).or_default().push(Inst::Read {
                    result,
                    address: home,
                    mode: ReadMode::Bits,
                });
                for ri in newly_covered {
                    covered[ri] = true;
                }
            }
        }
    }

    if hoisted.is_empty() {
        return false;
    }
    rewrite_and_compact(body, &HashMap::new(), &BTreeSet::new(), &hoisted);
    true
}

pub(super) fn reuse_demoted_values(pointees: &[Pointee], body: &mut Body, homes: &[AddressId]) {
    if homes.is_empty() || body.blocks.len() <= 1 {
        return;
    }
    let eligible: Vec<AddressId> = homes
        .iter()
        .copied()
        .filter(|&a| match body.addresses[a.index()].ty {
            PlaceTy::Value(ty) => !is_owned_block_ptr(pointees, ty),
            PlaceTy::Declared(_) => false,
        })
        .collect();
    if eligible.is_empty() {
        return;
    }
    let slot_of: HashMap<AddressId, usize> =
        eligible.iter().enumerate().map(|(i, &a)| (a, i)).collect();
    let m = eligible.len();
    let must_init = pass_must_store(body, &slot_of, m);
    let cfg = Cfg::build(body);
    pass_avail_reads(body, &slot_of, m, &cfg);
    if hoist_lca_reads(body, &eligible, &slot_of, &must_init, &cfg) {
        pass_avail_reads(body, &slot_of, m, &cfg);
    }
}

#[cfg(test)]
#[path = "reuse_tests.rs"]
pub(super) mod tests;
