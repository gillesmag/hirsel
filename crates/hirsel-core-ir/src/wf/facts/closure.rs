use super::lemmas::{AddDef, Row, SubDef, Term, ValueFacts, upper_const};
use super::sorted::Set;
use super::trans::{TransScratch, close_transitivity};
use std::cell::RefCell;

#[derive(Default)]
struct ClosureScratch {
    lt_add_lt: Vec<(Term, Term)>,
    lt_add_le: Vec<(Term, Term)>,
    lt_from_base: Vec<Term>,
    positive: Vec<(Term, bool)>,
    trans: TransScratch,
}

thread_local! {
    static SCRATCH: RefCell<ClosureScratch> = RefCell::new(ClosureScratch::default());
}

#[inline(always)]
fn bit_hit(bits: &[u64; 4], t: Term) -> bool {
    let idx = t.term_bit();
    (bits[idx >> 6] & (1u64 << (idx & 63))) != 0
}

#[inline(always)]
fn bit_set(bits: &mut [u64; 4], t: Term) {
    let idx = t.term_bit();
    bits[idx >> 6] |= 1u64 << (idx & 63);
}

#[inline(always)]
fn or4(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    [a[0] | b[0], a[1] | b[1], a[2] | b[2], a[3] | b[3]]
}

#[inline]
fn closure_key(facts: &ValueFacts, adds: &[AddDef], subs: &[SubDef]) -> [u64; 11] {
    let mut key = [0; 11];
    key[..7].copy_from_slice(&facts.fact_stamps());
    key[7..].copy_from_slice(&[
        adds.as_ptr() as u64,
        adds.len() as u64,
        subs.as_ptr() as u64,
        subs.len() as u64,
    ]);
    key
}

pub(super) fn close_lemmas(facts: &mut ValueFacts, adds: &[AddDef], subs: &[SubDef]) {
    let key = closure_key(facts, adds, subs);
    if facts.closed.all == Some(key) {
        return;
    }

    SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => close_lemmas_with(facts, adds, subs, &mut scratch),
        Err(_) => close_lemmas_with(facts, adds, subs, &mut ClosureScratch::default()),
    });
}

fn close_lemmas_with(
    facts: &mut ValueFacts,
    adds: &[AddDef],
    subs: &[SubDef],
    scratch: &mut ClosureScratch,
) {
    let ClosureScratch {
        lt_add_lt,
        lt_add_le,
        lt_from_base,
        positive,
        trans: trans_scratch,
    } = scratch;

    // Fixed depth (3 iterations) keeps closure bounded and deterministic.
    for _ in 0..3 {
        let mut changed = false;

        if !facts.eq.is_empty() {
            let eq_key = [facts.eq.stamp(), facts.consts.stamp()];
            if facts.closed.eq != Some(eq_key) {
                for &(a, b) in &facts.eq {
                    match (facts.canon(a), facts.canon(b)) {
                        (Term::Val(v), Term::Const(k)) | (Term::Const(k), Term::Val(v)) => {
                            changed |= facts.consts.insert(v, k) != Some(k);
                        }
                        _ => {}
                    }
                    if facts.le.insert((a, b)) {
                        changed = true;
                    }
                    if facts.le.insert((b, a)) {
                        changed = true;
                    }
                }
                if [facts.eq.stamp(), facts.consts.stamp()] == eq_key {
                    facts.closed.eq = Some(eq_key);
                }
            }
        }

        if !facts.le.is_empty() {
            let le_key = [
                facts.le.pairs.stamp(),
                facts.lt.pairs.stamp(),
                facts.ne.stamp(),
                facts.consts.stamp(),
            ];
            if facts.closed.le != Some(le_key) {
                let c_stamp = facts.consts.stamp();
                let le_cur = facts.le.delta_cursor();
                let lt_cur = facts.lt.delta_cursor();
                let ne_cur = facts.closed.ne_cursor();
                let mut dirty_any = facts.closed.le_delta.and_then(|(st, lc, tc, nc)| {
                    if st != c_stamp {
                        return None;
                    }
                    let (lel, ler) = facts.le.dirty_since(lc.0, lc.1)?;
                    let (ltl, ltr) = facts.lt.dirty_since(tc.0, tc.1)?;
                    let neb = facts.closed.ne_dirty_since(nc.0, nc.1)?;
                    Some(or4(or4(or4(lel, ler), or4(ltl, ltr)), neb))
                });
                let le_snap = facts.le.pairs.clone();
                let mut le_has_cval = facts.consts.overlaps(&facts.le.term_val_bits());
                let mut lt_idx = 0usize;
                let mut lt_stamp_sync = facts.lt.pairs.stamp();
                for &(a, b) in le_snap.iter() {
                    let (mut ca, mut cb) = if le_has_cval {
                        (facts.canon(a), facts.canon(b))
                    } else {
                        (a, b)
                    };
                    if let Some(ref d_any) = dirty_any
                        && !bit_hit(d_any, a)
                        && !bit_hit(d_any, b)
                        && (ca == a || !bit_hit(d_any, ca))
                        && (cb == b || !bit_hit(d_any, cb))
                    {
                        continue;
                    }
                    let is_val_const = matches!(
                        (ca, cb),
                        (Term::Val(_), Term::Const(_)) | (Term::Const(_), Term::Val(_))
                    );
                    let need_anti = if is_val_const {
                        true
                    } else if a != b {
                        if ca == a
                            && cb == b
                            && matches!((a, b), (Term::Val(_), Term::Val(_)))
                            && !facts.le.may_contain_pair(&(b, a))
                        {
                            false
                        } else {
                            let pair = if a < b { (a, b) } else { (b, a) };
                            !facts.eq.contains(&pair)
                        }
                    } else {
                        false
                    };
                    if need_anti && facts.proves_le_canon(b, a, cb, ca) {
                        match (ca, cb) {
                            (Term::Val(v), Term::Const(k)) | (Term::Const(k), Term::Val(v)) => {
                                if facts.consts.insert(v, k) != Some(k) {
                                    changed = true;
                                    le_has_cval = true;
                                    dirty_any = None;
                                    (ca, cb) = (facts.canon(a), facts.canon(b));
                                }
                            }
                            _ if a != b => {
                                let pair = if a < b { (a, b) } else { (b, a) };
                                changed |= facts.eq.insert(pair);
                            }
                            _ => {}
                        }
                    }
                    let already_in_lt = {
                        let lt_slice = facts.lt.as_slice();
                        if facts.lt.pairs.stamp() != lt_stamp_sync {
                            lt_idx = lt_slice.partition_point(|&p| p < (a, b));
                            lt_stamp_sync = facts.lt.pairs.stamp();
                        } else {
                            while lt_idx < lt_slice.len() && lt_slice[lt_idx] < (a, b) {
                                lt_idx += 1;
                            }
                        }
                        if lt_idx < lt_slice.len() && lt_slice[lt_idx] == (a, b) {
                            lt_idx += 1;
                            true
                        } else {
                            false
                        }
                    };
                    if !already_in_lt && facts.has_ne_canon(a, b, ca, cb) && facts.lt.insert((a, b))
                    {
                        changed = true;
                        if let Some(ref mut d) = dirty_any {
                            for t in [a, b, ca, cb] {
                                bit_set(d, t);
                            }
                        }
                    }
                    if (ca, cb) != (a, b)
                        && !(matches!(ca, Term::Const(_)) && matches!(cb, Term::Const(_)))
                        && facts.le.insert((ca, cb))
                    {
                        changed = true;
                        if let Some(ref mut d) = dirty_any {
                            bit_set(d, ca);
                            bit_set(d, cb);
                        }
                    }
                }
                if facts.consts.stamp() == c_stamp {
                    facts.closed.le_delta = Some((c_stamp, le_cur, lt_cur, ne_cur));
                    if [
                        facts.le.pairs.stamp(),
                        facts.lt.pairs.stamp(),
                        facts.ne.stamp(),
                    ] == [le_key[0], le_key[1], le_key[2]]
                    {
                        facts.closed.le = Some(le_key);
                    }
                }
            }
        }

        if !facts.lt.is_empty() {
            let lt_key = [facts.lt.pairs.stamp(), facts.consts.stamp()];
            if facts.closed.lt != Some(lt_key) {
                lt_add_lt.clear();
                lt_add_le.clear();
                let lt_has_cval = facts.consts.overlaps(&facts.lt.term_val_bits());
                let le_slice = facts.le.as_slice();
                let mut le_idx = 0usize;
                for &(a, b) in facts.lt.as_slice() {
                    if lt_has_cval {
                        let (ca, cb) = (facts.canon(a), facts.canon(b));
                        if (ca, cb) != (a, b)
                            && !(matches!(ca, Term::Const(_)) && matches!(cb, Term::Const(_)))
                        {
                            lt_add_lt.push((ca, cb));
                            lt_add_le.push((ca, cb));
                        }
                    }
                    while le_idx < le_slice.len() && le_slice[le_idx] < (a, b) {
                        le_idx += 1;
                    }
                    if le_idx < le_slice.len() && le_slice[le_idx] == (a, b) {
                        le_idx += 1;
                    } else {
                        lt_add_le.push((a, b));
                    }
                }
                for pair in lt_add_lt.drain(..) {
                    changed |= facts.lt.insert(pair);
                }
                for pair in lt_add_le.drain(..) {
                    changed |= facts.le.insert(pair);
                }
                if [facts.lt.pairs.stamp(), facts.consts.stamp()] == lt_key {
                    facts.closed.lt = Some(lt_key);
                }
            }
        }

        if !facts.le.is_empty() && facts.le.len() <= 256 {
            let input = (facts.le.delta_cursor(), facts.lt.delta_cursor());
            if facts.closed.trans != Some(input) {
                changed |= close_transitivity(facts, trans_scratch);
                facts.closed.trans = Some(input);
            }
        }

        if !adds.is_empty() {
            let adds_id = (adds.as_ptr() as u64, adds.len() as u64);
            let adds_other = [
                adds_id.0,
                adds_id.1,
                facts.consts.stamp(),
                facts.no_wrap_add.stamp(),
            ];
            let adds_key = [
                adds_id.0,
                adds_id.1,
                facts.consts.stamp(),
                facts.lt.pairs.stamp(),
                facts.le.pairs.stamp(),
                facts.no_wrap_add.stamp(),
            ];
            if facts.closed.adds != Some(adds_key) {
                let seeded = facts.closed.always_no_wrap_seeded == Some(adds_id);
                let le_cur = facts.le.delta_cursor();
                let lt_cur = facts.lt.delta_cursor();
                let dirty_adds = if seeded {
                    facts.closed.adds_delta.and_then(|(st, lc, tc)| {
                        if st != adds_other {
                            return None;
                        }
                        let (lel, _) = facts.le.dirty_since(lc.0, lc.1)?;
                        let (ltl, _) = facts.lt.dirty_since(tc.0, tc.1)?;
                        let lt_changed = facts.lt.dirty_changed(tc.0, tc.1);
                        Some((or4(lel, ltl), lt_changed))
                    })
                } else {
                    None
                };
                changed |= step_adds(facts, adds, seeded, dirty_adds, lt_from_base);
                facts.closed.always_no_wrap_seeded = Some(adds_id);
                if [
                    adds_id.0,
                    adds_id.1,
                    facts.consts.stamp(),
                    facts.no_wrap_add.stamp(),
                ] == adds_other
                {
                    facts.closed.adds_delta = Some((adds_other, le_cur, lt_cur));
                    if facts.le.pairs.stamp() == adds_key[4]
                        && facts.lt.pairs.stamp() == adds_key[3]
                    {
                        facts.closed.adds = Some(adds_key);
                    }
                }
            }
        }

        if !subs.is_empty() {
            let subs_other = [
                subs.as_ptr() as u64,
                subs.len() as u64,
                facts.consts.stamp(),
            ];
            let subs_key = [
                subs.as_ptr() as u64,
                subs.len() as u64,
                facts.consts.stamp(),
                facts.le.pairs.stamp(),
                facts.lt.pairs.stamp(),
                facts.ne.stamp(),
            ];
            if facts.closed.subs != Some(subs_key) {
                let le_cur = facts.le.delta_cursor();
                let lt_cur = facts.lt.delta_cursor();
                let ne_cur = facts.closed.ne_cursor();
                let dirty_subs = facts.closed.subs_delta.and_then(|(st, lc, tc, nc)| {
                    if st != subs_other {
                        return None;
                    }
                    let (lel, ler) = facts.le.dirty_since(lc.0, lc.1)?;
                    let (ltl, ltr) = facts.lt.dirty_since(tc.0, tc.1)?;
                    let neb = facts.closed.ne_dirty_since(nc.0, nc.1)?;
                    Some((or4(or4(lel, ltl), neb), or4(or4(ler, ltr), neb)))
                });
                changed |= step_subs(facts, subs, dirty_subs);
                if [
                    subs.as_ptr() as u64,
                    subs.len() as u64,
                    facts.consts.stamp(),
                ] == subs_other
                {
                    facts.closed.subs_delta = Some((subs_other, le_cur, lt_cur, ne_cur));
                    if facts.le.pairs.stamp() == subs_key[3]
                        && facts.lt.pairs.stamp() == subs_key[4]
                        && facts.ne.stamp() == subs_key[5]
                    {
                        facts.closed.subs = Some(subs_key);
                    }
                }
            }
        }

        if !facts.range_in.is_empty() {
            let ranges_other = [facts.range_in.stamp(), facts.consts.stamp()];
            let ranges_key = [
                facts.range_in.stamp(),
                facts.consts.stamp(),
                facts.le.pairs.stamp(),
                facts.lt.pairs.stamp(),
                facts.ne.stamp(),
            ];
            if facts.closed.ranges != Some(ranges_key) {
                let le_cur = facts.le.delta_cursor();
                let lt_cur = facts.lt.delta_cursor();
                let ne_cur = facts.closed.ne_cursor();
                let dirty_ranges = facts.closed.ranges_delta.and_then(|(st, lc, tc, nc)| {
                    if st != ranges_other {
                        return None;
                    }
                    let (lel, ler) = facts.le.dirty_since(lc.0, lc.1)?;
                    let (ltl, ltr) = facts.lt.dirty_since(tc.0, tc.1)?;
                    let neb = facts.closed.ne_dirty_since(nc.0, nc.1)?;
                    Some((lel, ler, or4(or4(ler, or4(ltl, ltr)), neb)))
                });
                changed |= step_ranges(facts, positive, dirty_ranges);
                if [facts.range_in.stamp(), facts.consts.stamp()] == ranges_other {
                    facts.closed.ranges_delta = Some((ranges_other, le_cur, lt_cur, ne_cur));
                    if facts.le.pairs.stamp() == ranges_key[2]
                        && facts.lt.pairs.stamp() == ranges_key[3]
                        && facts.ne.stamp() == ranges_key[4]
                    {
                        facts.closed.ranges = Some(ranges_key);
                    }
                }
            }
        }

        if !changed {
            facts.closed.val_mask = facts.referenced_val_mask(adds, subs);
            facts.closed.all = Some(closure_key(facts, adds, subs));
            break;
        }
    }
}

fn step_adds(
    facts: &mut ValueFacts,
    adds: &[AddDef],
    seeded: bool,
    mut dirty_adds: Option<([u64; 4], bool)>,
    lt_from_base: &mut Vec<Term>,
) -> bool {
    let mut changed = false;
    for add in adds {
        let r = Term::Val(add.result);
        let l = facts.canon(add.left);
        let k = facts.canon(add.right);
        if let Some((ref dl, lt_changed)) = dirty_adds
            && !bit_hit(dl, add.left)
            && !bit_hit(dl, add.right)
            && !bit_hit(dl, r)
            && !(lt_changed
                && ((k == Term::Const(1) && matches!(l, Term::Const(_)))
                    || (l == Term::Const(1) && matches!(k, Term::Const(_)))))
        {
            continue;
        }
        if let (Term::Const(x), Term::Const(y)) = (l, k)
            && let Some(sum) = x.checked_add(y)
            && facts.consts.insert(add.result, sum) != Some(sum)
        {
            changed = true;
            dirty_adds = None;
        }
        for (base, one, base_canon) in [(add.left, k, l), (add.right, l, k)] {
            if one == Term::Const(1) {
                lt_from_base.clear();
                match base_canon {
                    Term::Val(_) => {
                        for &(_, c) in facts.lt.right_slice(base) {
                            lt_from_base.push(c);
                        }
                    }
                    canon => {
                        for &(x, c) in facts.lt.as_slice() {
                            if x == base || facts.canon(x) == canon {
                                lt_from_base.push(c);
                            }
                        }
                    }
                }
                if !lt_from_base.is_empty() {
                    let lt_ins = facts.lt.insert((base, r));
                    let le_ins = facts.le.insert((base, r));
                    let mut r_ins = false;
                    for &c in lt_from_base.iter() {
                        r_ins |= facts.le.insert((r, c));
                    }
                    if lt_ins || le_ins || r_ins {
                        changed = true;
                        if let Some((ref mut dl, ref mut ltc)) = dirty_adds {
                            if lt_ins {
                                bit_set(dl, base);
                                *ltc = true;
                            }
                            if le_ins {
                                bit_set(dl, base);
                            }
                            if r_ins {
                                bit_set(dl, r);
                            }
                        }
                    }
                }
            }
        }
        let const_sum_upper = upper_const(facts, add.left)
            .and_then(|x| upper_const(facts, add.right).and_then(|y| x.checked_add(y)));
        if let Some(sum) = const_sum_upper
            && facts.le.insert((r, Term::Const(sum)))
        {
            changed = true;
            if let Some((ref mut dl, _)) = dirty_adds {
                bit_set(dl, r);
            }
        }
        let no_wrap = add.always_no_wrap
            || l == Term::Const(0)
            || k == Term::Const(0)
            || const_sum_upper.is_some()
            || (!facts.no_wrap_add.is_empty()
                && facts
                    .no_wrap_add
                    .contains(&(add.result, add.left, add.right)));
        if no_wrap {
            if !(add.always_no_wrap && seeded) {
                changed |= facts.range_in.insert((add.left, add.right, r));
                let li = facts.le.insert((add.left, r));
                let ri = facts.le.insert((add.right, r));
                if li || ri {
                    changed = true;
                    if let Some((ref mut dl, _)) = dirty_adds {
                        if li {
                            bit_set(dl, add.left);
                        }
                        if ri {
                            bit_set(dl, add.right);
                        }
                    }
                }
            }
            if facts.le.has_left(r) {
                let bounds = facts.le.right_slice(r);
                if !bounds.is_empty() {
                    changed |= merge_range_bounds(&mut facts.range_in, add.left, add.right, bounds);
                }
            }
        }
    }
    changed
}

fn merge_range_bounds(
    range_in: &mut Set<(Term, Term, Term)>,
    a: Term,
    k: Term,
    bounds: &[(Term, Term)],
) -> bool {
    let mut changed = false;
    let mut span = span_range_ak(range_in, a, k);
    let mut idx = span.start;
    for &(_, n) in bounds {
        let slice = range_in.as_slice();
        while idx < span.end && slice[idx].2 < n {
            idx += 1;
        }
        if idx < span.end && slice[idx].2 == n {
            idx += 1;
        } else {
            range_in.insert_at(idx, (a, k, n));
            span.end += 1;
            idx += 1;
            changed = true;
        }
    }
    changed
}

fn step_subs(
    facts: &mut ValueFacts,
    subs: &[SubDef],
    mut dirty_le: Option<([u64; 4], [u64; 4])>,
) -> bool {
    let mut changed = false;
    for sub in subs {
        let d = Term::Val(sub.result);
        let hi = sub.left;
        let lo = sub.right;
        let mut chi = facts.canon(hi);
        let mut clo = facts.canon(lo);
        if let Some((ref dl, ref dr)) = dirty_le {
            let cd = facts.canon(d);
            let relevant = bit_hit(dl, lo)
                || bit_hit(dr, lo)
                || bit_hit(dr, hi)
                || bit_hit(dl, d)
                || bit_hit(dr, d)
                || (clo != lo && (bit_hit(dl, clo) || bit_hit(dr, clo)))
                || (chi != hi && bit_hit(dr, chi))
                || (cd != d && (bit_hit(dl, cd) || bit_hit(dr, cd)));
            if !relevant {
                continue;
            }
        }
        if let (Term::Const(x), Term::Const(y)) = (chi, clo)
            && let Some(diff) = x.checked_sub(y)
            && facts.consts.insert(sub.result, diff) != Some(diff)
        {
            changed = true;
            dirty_le = None;
            chi = facts.canon(hi);
            clo = facts.canon(lo);
        }
        if facts.proves_le_canon(lo, hi, clo, chi) {
            let mut mark = |a: Term, b: Term| {
                if let Some((ref mut dl, ref mut dr)) = dirty_le {
                    bit_set(dl, a);
                    bit_set(dr, b);
                }
            };
            if facts.le.insert((d, hi)) {
                changed = true;
                mark(d, hi);
            }
            changed |= facts.range_in.insert((lo, d, hi));
            let cd = facts.canon(d);
            if (facts.has_ne_canon(d, Term::Const(0), cd, Term::Const(0))
                || facts.proves_lt_canon(Term::Const(0), d, Term::Const(0), cd))
                && (facts.lt.insert((lo, hi)) | facts.le.insert((lo, hi)))
            {
                changed = true;
                mark(lo, hi);
            }
            if (facts.has_ne_canon(lo, Term::Const(0), clo, Term::Const(0))
                || facts.proves_lt_canon(Term::Const(0), lo, Term::Const(0), clo)
                || facts.proves_le_canon(Term::Const(1), lo, Term::Const(1), clo))
                && (facts.lt.insert((d, hi)) | facts.le.insert((d, hi)))
            {
                changed = true;
                mark(d, hi);
            }
            if facts.proves_lt_canon(lo, hi, clo, chi) && facts.le.insert((Term::Const(1), d)) {
                changed = true;
                mark(Term::Const(1), d);
            }
        }
    }
    changed
}

fn step_ranges(
    facts: &mut ValueFacts,
    positive: &mut Vec<(Term, bool)>,
    mut dirty: Option<([u64; 4], [u64; 4], [u64; 4])>,
) -> bool {
    let mut changed = false;
    let range_stamp = facts.range_in.stamp();
    let previous = facts.closed.range_le.take();
    let all_bounds = dirty.is_some() || previous.as_ref().is_some_and(|r| r.stamp() == range_stamp);
    let mut known = previous.as_ref().map_or(&[][..], Set::as_slice);
    let ranges = facts.range_in.clone();
    positive.clear();
    let mut positive_at = None;
    let mut le_row: Option<Row> = None;
    let mut lt_row: Option<Row> = None;
    let mut ak_cache: Option<(Term, Term, std::ops::Range<usize>, u64)> = None;
    let mut a_cache: Option<(Term, std::ops::Range<usize>, u64)> = None;

    for &range @ (a, k, n) in &ranges {
        let le_done = all_bounds || {
            while known.first().is_some_and(|r| *r < range) {
                known = &known[1..];
            }
            known.first() == Some(&range)
        };
        let (check_pos, check_bound, check_len) = match &dirty {
            Some((le_dl, le_dr, pos_dr)) => {
                let k_pos = bit_hit(pos_dr, k) || {
                    let ck = facts.canon(k);
                    ck != k && bit_hit(pos_dr, ck)
                };
                (k_pos, bit_hit(le_dl, n), bit_hit(le_dr, k))
            }
            None => (true, true, true),
        };
        if le_done && !check_pos && !check_bound && !check_len {
            continue;
        }
        let an_ok = a != n && !(matches!(a, Term::Const(_)) && matches!(n, Term::Const(_)));
        if !le_done {
            if an_ok {
                changed |= facts.le.insert_from(&mut le_row, a, n);
            }
            if k != n && !(matches!(k, Term::Const(_)) && matches!(n, Term::Const(_))) {
                changed |= facts.le.insert((k, n));
            }
        }
        if an_ok && check_pos {
            let at = [
                facts.consts.stamp(),
                facts.le.pairs.stamp(),
                facts.lt.pairs.stamp(),
                facts.ne.stamp(),
            ];
            if positive_at != Some(at) {
                positive.clear();
                positive_at = Some(at);
            }
            let pos = match positive.iter().find(|&&(x, _)| x == k) {
                Some(&(_, pos)) => pos,
                None => {
                    let ck = facts.canon(k);
                    let pos = facts.has_ne_canon(k, Term::Const(0), ck, Term::Const(0))
                        || facts.proves_lt_canon(Term::Const(0), k, Term::Const(0), ck)
                        || facts.proves_le_canon(Term::Const(1), k, Term::Const(1), ck);
                    positive.push((k, pos));
                    pos
                }
            };
            if pos && facts.lt.insert_from(&mut lt_row, a, n) {
                changed = true;
                if let Some((_, _, ref mut pos_dr)) = dirty {
                    bit_set(pos_dr, a);
                    bit_set(pos_dr, n);
                }
            }
        }

        if facts.range_in.len() <= 256 {
            if check_bound && facts.le.has_left(n) {
                let right = facts.le.right_slice(n);
                if !right.is_empty() {
                    let cur_stamp = facts.range_in.stamp();
                    let span = match &mut ak_cache {
                        Some((ca, ck, sp, st)) if *ca == a && *ck == k && *st == cur_stamp => sp,
                        _ => {
                            let sp = span_range_ak(&facts.range_in, a, k);
                            let entry = ak_cache.insert((a, k, sp, cur_stamp));
                            &mut entry.2
                        }
                    };
                    let mut idx = span.start;
                    for &(_, m) in right {
                        if m == n {
                            continue;
                        }
                        if facts.range_in.len() > 256 {
                            break;
                        }
                        let slice = facts.range_in.as_slice();
                        while idx < span.end && slice[idx].2 < m {
                            idx += 1;
                        }
                        if idx < span.end && slice[idx].2 == m {
                            idx += 1;
                        } else {
                            facts.range_in.insert_at(idx, (a, k, m));
                            span.end += 1;
                            idx += 1;
                            changed = true;
                        }
                    }
                    if let Some((_, _, _, st)) = &mut ak_cache {
                        *st = facts.range_in.stamp();
                    }
                }
            }
            if check_len && facts.range_in.len() <= 256 && facts.le.has_right(k) {
                let left = facts.le.left_slice(k);
                if !left.is_empty() {
                    let cur_stamp = facts.range_in.stamp();
                    let span = match &mut a_cache {
                        Some((ca, sp, st)) if *ca == a && *st == cur_stamp => sp,
                        _ => {
                            let sp = facts.range_in.span(&a, |(x, _, _)| x);
                            let entry = a_cache.insert((a, sp, cur_stamp));
                            &mut entry.1
                        }
                    };
                    let mut idx = span.start;
                    for &(_, k2) in left {
                        if k2 == k {
                            continue;
                        }
                        if facts.range_in.len() > 256 {
                            break;
                        }
                        let target = (a, k2, n);
                        let slice = &facts.range_in.as_slice()[idx..span.end];
                        let mut step = 1usize;
                        let pos = if slice.is_empty() || slice[0] >= target {
                            0
                        } else {
                            while step < slice.len() && slice[step] < target {
                                step <<= 1;
                            }
                            let lo = step >> 1;
                            let hi = step.min(slice.len());
                            lo + slice[lo..hi].partition_point(|x| *x < target)
                        };
                        idx += pos;
                        if idx < span.end && facts.range_in.as_slice()[idx] == target {
                            idx += 1;
                        } else {
                            facts.range_in.insert_at(idx, target);
                            span.end += 1;
                            idx += 1;
                            changed = true;
                        }
                    }
                    if let Some((_, _, st)) = &mut a_cache {
                        *st = facts.range_in.stamp();
                    }
                }
            }
        }
    }
    facts.closed.range_le = Some(ranges);
    changed
}

#[inline]
fn span_range_ak(range_in: &Set<(Term, Term, Term)>, a: Term, k: Term) -> std::ops::Range<usize> {
    let items = range_in.as_slice();
    let start = items.partition_point(|&(x, y, _)| x < a || (x == a && y < k));
    if start == items.len() || items[start].0 != a || items[start].1 != k {
        return start..start;
    }
    let rest = &items[start..];
    let mut step = 1usize;
    while step < rest.len() && rest[step].0 == a && rest[step].1 == k {
        step <<= 1;
    }
    let lo = step >> 1;
    let hi = step.min(rest.len());
    let len = lo + rest[lo..hi].partition_point(|&(x, y, _)| x == a && y == k);
    start..start + len
}
