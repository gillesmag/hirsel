//! Exhaustive u8-triple oracle tests for the closed lemma function (§4.1).

use super::*;

/// Independent exhaustive oracle over all `u8` triples (COREIR-POINTER-PROVENANCE §4.1):
/// verifies every lemma implemented in `close_lemmas` against exact arithmetic.
#[test]
fn lemma_oracle_all_u8_triples() {
    for a in 0u8..=255 {
        for b in 0u8..=255 {
            // Lemma: antisymmetry
            assert_eq!(a <= b && b <= a, a == b);
            // Lemma: Le && Ne => Lt
            assert_eq!(a <= b && a != b, a < b);
            // Lemma: integer step bounds (a < b <=> a + 1 <= b <=> a <= b - 1)
            if a < 255 {
                assert_eq!(a < b, a + 1 <= b);
            }
            if b > 0 {
                assert_eq!(a < b, a <= b - 1);
            }
            // Lemma: difference d = hi - lo (with hi = a, lo = b)
            if b <= a {
                let d = a - b;
                assert!(d <= a);
                assert!(u16::from(b) + u16::from(d) <= u16::from(a));
                if d != 0 {
                    assert!(b < a);
                }
                if b >= 1 {
                    assert!(d < a);
                }
            }
            if b < a {
                let d = a - b;
                assert!(d >= 1 && d <= a);
            }
            // Lemma: min / max / bitand / shr / rem
            let mn = a.min(b);
            assert!(mn <= a && mn <= b);
            let mx = a.max(b);
            assert!(a <= mx && b <= mx);
            let ba = a & b;
            assert!(ba <= a && ba <= b);
            if b != 0 {
                assert!(a % b < b);
            }
            if b < 8 {
                assert!((a >> b) <= a);
            }
            for c in 0u8..=255 {
                // Variable stride, including zero and both factor orders.
                if a <= b
                    && let Some(limit) = b.checked_mul(c)
                {
                    let start = a.checked_mul(c).unwrap();
                    assert_eq!(c.checked_mul(a), Some(start));
                    assert_eq!(c.checked_mul(b), Some(limit));
                    assert!(start <= limit);
                    if a < b {
                        assert!(start.checked_add(c).unwrap() <= limit);
                    }
                }
                // Lemma: transitivity
                if a <= b && b <= c {
                    assert!(a <= c);
                }
                if a < b && b <= c {
                    assert!(a < c);
                }
                if a <= b && b < c {
                    assert!(a < c);
                }
                // Lemma: successor (a + 1 <= c when a < c)
                if a < c {
                    let s = a.checked_add(1).expect("a < c <= 255 implies a + 1 fits");
                    assert!(s <= c && a < s);
                }
                // Lemma: non-wrapping sum range
                if let Some(e) = a.checked_add(b)
                    && e <= c
                {
                    assert!(u16::from(a) + u16::from(b) <= u16::from(c));
                    assert!(a <= c && b <= c);
                    if b >= 1 {
                        assert!(a < c);
                    }
                }
                // Lemma: RangeIn monotonicity with subtraction
                if a <= c {
                    let room = c - a;
                    if b <= room {
                        assert!(u16::from(a) + u16::from(b) <= u16::from(c));
                        if b >= 1 {
                            assert!(a < c);
                        }
                    }
                }
            }
        }
    }
}

/// Direct smoke test of `close_lemmas` matching the oracle properties symbolically.
#[test]
fn close_lemmas_proves_range_and_reverse_index() {
    // require_copy_range: at <= len, room = len - at, count <= room => RangeIn(at, count, len)
    let mut f = ValueFacts::default();
    let (at, len, room, count) = (0u32, 1, 2, 3);
    f.add_le(Term::Val(at), Term::Val(len));
    f.add_le(Term::Val(count), Term::Val(room));
    f.add_ne(Term::Val(count), Term::Const(0));
    let subs = vec![SubDef {
        result: room,
        left: Term::Val(len),
        right: Term::Val(at),
    }];
    close_lemmas(&mut f, &[], &subs);
    assert!(f.proves_range_in(Term::Val(at), Term::Val(count), Term::Val(len)));
    assert!(f.proves_lt(Term::Val(at), Term::Val(len)));

    // decode_inline reverse drop loop: index < N, i < index, rem = index - i, earlier = rem - 1 => earlier < N
    let mut f2 = ValueFacts::default();
    let (index, i, rem, earlier) = (0u32, 1, 2, 3);
    f2.add_lt(Term::Val(index), Term::Const(8));
    f2.add_lt(Term::Val(i), Term::Val(index));
    let subs2 = vec![
        SubDef {
            result: rem,
            left: Term::Val(index),
            right: Term::Val(i),
        },
        SubDef {
            result: earlier,
            left: Term::Val(rem),
            right: Term::Const(1),
        },
    ];
    close_lemmas(&mut f2, &[], &subs2);
    assert!(f2.proves_lt(Term::Val(earlier), Term::Const(8)));
}

/// A one-case row is in case 0 wherever it is read: there is no other case whose
/// layout a `case_field 0` could misread. The quic laws regressed on a constant
/// `UdpOptions(..)` lowered to a static aggregate and read field by field without a
/// `set_case` or `case` in the body, and on a `UdpTx` built in list storage whose
/// `set_case` fact a write through a field pointer killed. A row with a second case
/// still needs the fact.
#[test]
fn case_field_of_a_one_case_row_needs_no_case_fact() {
    let module = |row: &str, base: &str| {
        format!(
            "core v1\ntype t0 = own \"Opts\" {row}\nstatic d0 = aggregate t0 case 0 [64, 1536]\nsig g0 = (borrow mut(place t0)) -> (u32)\ninst n0 = p@0/m/f [] []\nfn f0 = n0 g0 {{\n  addr a0 = v1 : t0\n  addr a1 = {base} : t0\n  addr a2 = a1 case 0 1 : u32\nb0(v0: ptr(place t0)):\n  v1: ptr(static d0) = static d0\n  address a0\n  v2: ptr(place t0) = pointer a0\n  address a1\n  address a2\n  v3: u32 = read a2\n  return v3\n}}\n"
        )
    };
    let one = "| Opts { slots: u32, bytes: u32 }";
    let two = "| Opts { slots: u32, bytes: u32 } | Closed { }";
    for base in ["v2", "v0"] {
        let m = crate::text::parse(&module(one, base)).unwrap();
        crate::wf::module(&m).unwrap_or_else(|e| panic!("one-case row through {base}: {e}"));
    }
    for base in ["v0"] {
        let m = crate::text::parse(&module(two, base)).unwrap();
        let err = crate::wf::module(&m).expect_err("a two-case row needs Case(P, 0)");
        assert!(
            err.contains("case_field 0 where the case is not known"),
            "{base}: {err}"
        );
    }
}

/// `Case(P, k)` is a fact about the element an `index` step reaches, keyed by its
/// index value. Before, an `index` cut the place, so every element of a list
/// shared one key: a store into `a[i]`'s payload killed `Case(a[i])` (the handoff
/// seed's `fleet/laws/partition_phase` and a variant list literal broke), and a
/// `set_case` on `a[i]` let `case_field` read `a[j]` as that case.
#[test]
fn case_facts_hold_of_the_indexed_element() {
    let check = |(i, j): (&str, &str), body: &str| {
        let text = format!(
            "core v1\ntype t0 = own \"Ev\" | A {{ x: u32 }} | B {{ y: u32 }}\ntype t1 = own \"List\" {{ items: seq t0 }}\nsig g0 = (&mut t1, u64, u64) -> (u32)\ninst n0 = p@0/m/f [] []\nfn f0 = n0 g0 {{\n  addr a0 = v0 field 0 seq len : u64\n  addr a1 = v0 field 0 deref index {i} : t0\n  addr a2 = v0 field 0 deref index {j} : t0\n  addr a3 = a1 case 1 0 : u32\n  addr a4 = a2 case 1 0 : u32\n  addr a5 = v0 field 0 deref index {i} case 1 0 : u32\n  addr a6 = a2 case 0 0 : u32\nb0(v0: ptr(place t1), v1: u64, v2: u64):\n  v3: u64 = const 0\n  v4: u64 = const 1\n  address a0\n  v5: u64 = read a0\n  v6: bool = lt {i}, v5\n  branch v6, b1, b3\nb1:\n  v7: bool = lt {j}, v5\n  branch v7, b2, b3\nb2:\n  address a1\n  address a2\n  set_case a1, 1\n{body}b3:\n  v8: u32 = const 0\n  return v8\n}}\n"
        );
        crate::wf::module(&crate::text::parse(&text).unwrap())
    };
    let unknown = "case_field 1 where the case is not known";
    // A store into `a[i]`'s payload leaves `Case(a[i], 1)`, read through `a[i]` or
    // one walk from the list.
    for at in ["a3", "a5"] {
        let body = format!(
            "  address a3\n  v9: u32 = const 5\n  store a3, v9\n  address {at}\n  v10: u32 = read {at}\n  return v10\n"
        );
        check(("v1", "v2"), &body).unwrap_or_else(|e| panic!("{at}: {e}"));
    }
    // `a[j]` may be another element: its case is unknown.
    let other = "  address a4\n  v9: u32 = read a4\n  return v9\n";
    let err = check(("v1", "v2"), other).expect_err("a[j] is not a[i]");
    assert!(err.contains(unknown), "{err}");
    // Two constant indices are two elements, as a variant list literal is built:
    // `set_case a[1]` and a store into its payload leave `Case(a[0], 1)`.
    let literal = |second: &str| {
        format!(
            "  address a3\n  v9: u32 = const 5\n  store a3, v9\n  set_case {second}, 0\n  address a6\n  v10: u32 = const 6\n  store a6, v10\n  address a3\n  v11: u32 = read a3\n  return v11\n"
        )
    };
    check(("v3", "v4"), &literal("a2")).expect("a[0] keeps its case");
    let err = check(("v3", "v3"), &literal("a2")).expect_err("a[0] is a[0]");
    assert!(err.contains(unknown), "{err}");
    // A whole write of `a[0]` leaves `a[1]`; a run of elements from `a[0]` may
    // reach it.
    let ranged = |len: &str| {
        format!(
            "  v9: u64 = const 2\n  move a2, a2, {len}\n  address a3\n  v10: u32 = read a3\n  return v10\n"
        )
    };
    check(("v4", "v3"), &ranged("whole")).expect("a[0] alone");
    let err = check(("v4", "v3"), &ranged("elements v9")).expect_err("a[0..2] holds a[1]");
    assert!(err.contains(unknown), "{err}");
}

/// Reference BTreeSet/BTreeMap closure matching the original pre-optimization
/// specification, used to verify 100% exact equivalence across dense, capped,
/// multi-step, and intersecting `ValueFacts` states.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
struct RefFacts {
    contradiction: bool,
    consts: BTreeMap<u32, u64>,
    lt: BTreeSet<(Term, Term)>,
    le: BTreeSet<(Term, Term)>,
    eq: BTreeSet<(Term, Term)>,
    ne: BTreeSet<(Term, Term)>,
    no_wrap_add: BTreeSet<(u32, Term, Term)>,
    range_in: BTreeSet<(Term, Term, Term)>,
}

impl RefFacts {
    fn from_vf(v: &ValueFacts) -> Self {
        Self {
            contradiction: v.contradiction,
            consts: v.consts.iter().map(|(&k, &val)| (k, val)).collect(),
            lt: v.lt.iter().copied().collect(),
            le: v.le.iter().copied().collect(),
            eq: v.eq.iter().copied().collect(),
            ne: v.ne.iter().copied().collect(),
            no_wrap_add: v.no_wrap_add.iter().copied().collect(),
            range_in: v.range_in.iter().copied().collect(),
        }
    }

    fn canon(&self, t: Term) -> Term {
        match t {
            Term::Val(v) => self.consts.get(&v).map_or(t, |&k| Term::Const(k)),
            Term::Const(_) => t,
        }
    }

    fn has_ne(&self, a: Term, b: Term) -> bool {
        let (ca, cb) = (self.canon(a), self.canon(b));
        if let (Term::Const(x), Term::Const(y)) = (ca, cb) {
            return x != y;
        }
        for (x, y) in [(a, b), (ca, cb), (a, cb), (ca, b)] {
            let pair = if x < y { (x, y) } else { (y, x) };
            if self.ne.contains(&pair) {
                return true;
            }
        }
        false
    }

    fn proves_le(&self, a: Term, b: Term) -> bool {
        let (ca, cb) = (self.canon(a), self.canon(b));
        if ca == cb || a == b || ca == Term::Const(0) {
            return true;
        }
        if let (Term::Const(x), Term::Const(y)) = (ca, cb) {
            return x <= y;
        }
        for (x, y) in [(a, b), (ca, cb), (a, cb), (ca, b)] {
            if x == y || self.le.contains(&(x, y)) || self.lt.contains(&(x, y)) {
                return true;
            }
        }
        if let Term::Const(c) = cb {
            for x in [a, ca] {
                if self
                    .le
                    .iter()
                    .any(|&(l, y)| l == x && matches!(self.canon(y), Term::Const(k) if k <= c))
                    || self.lt.iter().any(|&(l, y)| {
                        l == x && matches!(self.canon(y), Term::Const(k) if k > 0 && k - 1 <= c)
                    })
                {
                    return true;
                }
            }
        }
        if let Term::Const(c) = ca {
            for y in [b, cb] {
                if self
                    .le
                    .iter()
                    .any(|&(x, r)| r == y && matches!(self.canon(x), Term::Const(k) if c <= k))
                    || self.lt.iter().any(|&(x, r)| {
                        r == y
                            && matches!(self.canon(x), Term::Const(k) if k < u64::MAX && c <= k + 1)
                    })
                {
                    return true;
                }
            }
        }
        false
    }

    fn proves_lt(&self, a: Term, b: Term) -> bool {
        let (ca, cb) = (self.canon(a), self.canon(b));
        if let (Term::Const(x), Term::Const(y)) = (ca, cb) {
            return x < y;
        }
        for (x, y) in [(a, b), (ca, cb), (a, cb), (ca, b)] {
            if self.lt.contains(&(x, y)) || (self.proves_le(x, y) && self.has_ne(x, y)) {
                return true;
            }
        }
        if let Term::Const(c) = cb
            && c > 0
            && self.proves_le(a, Term::Const(c - 1))
        {
            return true;
        }
        if let Term::Const(c) = ca
            && c < u64::MAX
            && self.proves_le(Term::Const(c + 1), b)
        {
            return true;
        }
        false
    }

    fn upper_const(&self, t: Term) -> Option<u64> {
        if let Term::Const(k) = self.canon(t) {
            return Some(k);
        }
        self.le
            .iter()
            .filter(|&&(a, _)| a == t)
            .filter_map(|&(_, b)| match self.canon(b) {
                Term::Const(k) => Some(k),
                _ => None,
            })
            .min()
    }

    fn close_lemmas(&mut self, adds: &[AddDef], subs: &[SubDef]) {
        for _ in 0..3 {
            let mut changed = false;
            let eq_snap: Vec<_> = self.eq.iter().copied().collect();
            for (a, b) in eq_snap {
                match (self.canon(a), self.canon(b)) {
                    (Term::Val(v), Term::Const(k)) | (Term::Const(k), Term::Val(v)) => {
                        changed |= self.consts.insert(v, k) != Some(k);
                    }
                    _ => {}
                }
                changed |= self.le.insert((a, b));
                changed |= self.le.insert((b, a));
            }
            let le_snap: Vec<_> = self.le.iter().copied().collect();
            for &(a, b) in &le_snap {
                if self.proves_le(b, a) {
                    match (self.canon(a), self.canon(b)) {
                        (Term::Val(v), Term::Const(k)) | (Term::Const(k), Term::Val(v)) => {
                            changed |= self.consts.insert(v, k) != Some(k);
                        }
                        _ if a != b => {
                            let pair = if a < b { (a, b) } else { (b, a) };
                            changed |= self.eq.insert(pair);
                        }
                        _ => {}
                    }
                }
                if self.has_ne(a, b) {
                    changed |= self.lt.insert((a, b));
                }
                let (ca, cb) = (self.canon(a), self.canon(b));
                if (ca, cb) != (a, b)
                    && !(matches!(ca, Term::Const(_)) && matches!(cb, Term::Const(_)))
                {
                    changed |= self.le.insert((ca, cb));
                }
            }
            let lt_snap: Vec<_> = self.lt.iter().copied().collect();
            for &(a, b) in &lt_snap {
                let (ca, cb) = (self.canon(a), self.canon(b));
                if (ca, cb) != (a, b)
                    && !(matches!(ca, Term::Const(_)) && matches!(cb, Term::Const(_)))
                {
                    changed |= self.lt.insert((ca, cb));
                    changed |= self.le.insert((ca, cb));
                }
                changed |= self.le.insert((a, b));
            }
            if self.le.len() <= 256 {
                let le_all: Vec<_> = self.le.iter().copied().collect();
                let lt_all: Vec<_> = self.lt.iter().copied().collect();
                for &(a, b) in &le_all {
                    for &(b2, c) in &le_all {
                        if b == b2
                            && a != c
                            && !(matches!(a, Term::Const(_)) && matches!(c, Term::Const(_)))
                        {
                            changed |= self.le.insert((a, c));
                        }
                    }
                    for &(b2, c) in &lt_all {
                        if b == b2
                            && a != c
                            && !(matches!(a, Term::Const(_)) && matches!(c, Term::Const(_)))
                        {
                            changed |= self.lt.insert((a, c));
                            changed |= self.le.insert((a, c));
                        }
                    }
                }
                for &(a, b) in &lt_all {
                    for &(b2, c) in &le_all {
                        if b == b2
                            && a != c
                            && !(matches!(a, Term::Const(_)) && matches!(c, Term::Const(_)))
                        {
                            changed |= self.lt.insert((a, c));
                            changed |= self.le.insert((a, c));
                        }
                    }
                }
            }
            for add in adds {
                let r = Term::Val(add.result);
                let l = self.canon(add.left);
                let k = self.canon(add.right);
                if let (Term::Const(x), Term::Const(y)) = (l, k)
                    && let Some(sum) = x.checked_add(y)
                {
                    changed |= self.consts.insert(add.result, sum) != Some(sum);
                }
                for (base, one) in [(add.left, k), (add.right, l)] {
                    if one == Term::Const(1) {
                        let lt_from_base: Vec<Term> = self
                            .lt
                            .iter()
                            .filter_map(|&(x, c)| {
                                (x == base || self.canon(x) == self.canon(base)).then_some(c)
                            })
                            .collect();
                        for c in lt_from_base {
                            changed |= self.le.insert((r, c));
                            changed |= self.lt.insert((base, r));
                            changed |= self.le.insert((base, r));
                        }
                    }
                }
                let const_sum_upper = self
                    .upper_const(add.left)
                    .zip(self.upper_const(add.right))
                    .and_then(|(x, y)| x.checked_add(y));
                if let Some(sum) = const_sum_upper {
                    changed |= self.le.insert((r, Term::Const(sum)));
                }
                let no_wrap = add.always_no_wrap
                    || self
                        .no_wrap_add
                        .contains(&(add.result, add.left, add.right))
                    || l == Term::Const(0)
                    || k == Term::Const(0)
                    || const_sum_upper.is_some();
                if no_wrap {
                    changed |= self.range_in.insert((add.left, add.right, r));
                    changed |= self.le.insert((add.left, r));
                    changed |= self.le.insert((add.right, r));
                    let bounds: Vec<Term> = self
                        .le
                        .iter()
                        .filter_map(|&(x, n)| (x == r).then_some(n))
                        .collect();
                    for n in bounds {
                        changed |= self.range_in.insert((add.left, add.right, n));
                    }
                }
            }
            for sub in subs {
                let d = Term::Val(sub.result);
                let hi = sub.left;
                let lo = sub.right;
                if let (Term::Const(x), Term::Const(y)) = (self.canon(hi), self.canon(lo))
                    && let Some(diff) = x.checked_sub(y)
                {
                    changed |= self.consts.insert(sub.result, diff) != Some(diff);
                }
                if self.proves_le(lo, hi) {
                    changed |= self.le.insert((d, hi));
                    changed |= self.range_in.insert((lo, d, hi));
                    if self.has_ne(d, Term::Const(0)) || self.proves_lt(Term::Const(0), d) {
                        changed |= self.lt.insert((lo, hi));
                        changed |= self.le.insert((lo, hi));
                    }
                    if self.has_ne(lo, Term::Const(0))
                        || self.proves_lt(Term::Const(0), lo)
                        || self.proves_le(Term::Const(1), lo)
                    {
                        changed |= self.lt.insert((d, hi));
                        changed |= self.le.insert((d, hi));
                    }
                }
                if self.proves_lt(lo, hi) {
                    changed |= self.le.insert((Term::Const(1), d));
                    changed |= self.le.insert((d, hi));
                    changed |= self.range_in.insert((lo, d, hi));
                }
            }
            let ranges: Vec<_> = self.range_in.iter().copied().collect();
            for (a, k, n) in ranges {
                if a != n && !(matches!(a, Term::Const(_)) && matches!(n, Term::Const(_))) {
                    changed |= self.le.insert((a, n));
                }
                if k != n && !(matches!(k, Term::Const(_)) && matches!(n, Term::Const(_))) {
                    changed |= self.le.insert((k, n));
                }
                let pos = self.has_ne(k, Term::Const(0))
                    || self.proves_lt(Term::Const(0), k)
                    || self.proves_le(Term::Const(1), k);
                if pos && a != n && !(matches!(a, Term::Const(_)) && matches!(n, Term::Const(_))) {
                    changed |= self.lt.insert((a, n));
                    changed |= self.le.insert((a, n));
                }
                let rights: Vec<Term> = self
                    .le
                    .iter()
                    .filter_map(|&(x, m)| (x == n && m != n).then_some(m))
                    .collect();
                for m in rights {
                    if self.range_in.len() <= 256 {
                        changed |= self.range_in.insert((a, k, m));
                    }
                }
                let lefts: Vec<Term> = self
                    .le
                    .iter()
                    .filter_map(|&(k2, y)| (y == k && k2 != k).then_some(k2))
                    .collect();
                for k2 in lefts {
                    if self.range_in.len() <= 256 {
                        changed |= self.range_in.insert((a, k2, n));
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
}

/// Deterministic stress test asserting bit-for-bit equivalence between the
/// optimized `close_lemmas`, bit-matrix transitivity (both <=64, 65..128, and
/// >128 distinct terms), per-step caching, `range_in` cap at 256, `intersect`,
/// and `forget_val` against the reference `BTreeSet` closure.
#[test]
fn optimized_closure_matches_reference_exact() {
    let mut seed = 0x517c_c1b7_2722_0a95u64;
    let mut next = || -> u64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    // Exercise wide graphs (>128 distinct terms to cover all 3 bit-matrix widths),
    // cap crossings (>256 pairs / >256 range_in), incremental re-closures,
    // `intersect`, and `forget_val`.
    for case in 0..80usize {
        let n_vals: u32 = match case % 4 {
            0 => 12,
            1 => 48,
            2 => 90,
            _ => 150,
        };
        let rand_term = |next: &mut dyn FnMut() -> u64| -> Term {
            let r = next();
            if r % 5 == 0 {
                let consts = [0u64, 1, 2, 4, 8, 16, 255, u64::MAX - 1, u64::MAX];
                Term::Const(consts[(r as usize / 5) % consts.len()])
            } else {
                Term::Val((r as u32) % n_vals)
            }
        };

        let mut adds = Vec::new();
        for i in 0..(case % 16) {
            adds.push(AddDef {
                result: (i as u32) % n_vals,
                left: rand_term(&mut next),
                right: rand_term(&mut next),
                always_no_wrap: next().is_multiple_of(2),
            });
        }
        let mut subs = Vec::new();
        for i in 0..(case % 12) {
            subs.push(SubDef {
                result: ((i + 3) as u32) % n_vals,
                left: rand_term(&mut next),
                right: rand_term(&mut next),
            });
        }

        let mut vf = ValueFacts::default();
        let mut vf2 = ValueFacts::default();
        let steps = if n_vals >= 150 { 160 } else { 40 };
        for _ in 0..steps {
            let a = rand_term(&mut next);
            let b = rand_term(&mut next);
            match next() % 6 {
                0 => vf.add_le(a, b),
                1 => vf.add_lt(a, b),
                2 => vf.add_eq(a, b),
                3 => vf.add_ne(a, b),
                4 => vf.add_const((next() as u32) % n_vals, next() % 12),
                _ => {
                    let c = rand_term(&mut next);
                    vf.range_in.insert((a, b, c));
                }
            }
            if next().is_multiple_of(3) {
                let a2 = rand_term(&mut next);
                let b2 = rand_term(&mut next);
                vf2.add_le(a2, b2);
            }
        }

        // Round 1: initial closure from fresh state.
        let mut rf = RefFacts::from_vf(&vf);
        close_lemmas(&mut vf, &adds, &subs);
        rf.close_lemmas(&adds, &subs);
        assert_eq!(RefFacts::from_vf(&vf), rf, "case {case} round 1");

        // Round 2: incremental mutation on top of cached ClosedSteps.
        let x = rand_term(&mut next);
        let y = rand_term(&mut next);
        match case % 4 {
            0 => vf.add_le(x, y),
            1 => vf.add_lt(x, y),
            2 => vf.add_ne(x, y),
            _ => vf.add_const((next() as u32) % n_vals, next() % 8),
        }
        let mut rf2 = RefFacts::from_vf(&vf);
        close_lemmas(&mut vf, &adds, &subs);
        rf2.close_lemmas(&adds, &subs);
        assert_eq!(RefFacts::from_vf(&vf), rf2, "case {case} incremental");

        // Round 3: second closure call (hits cache if Round 2 reached fixpoint,
        // or runs another 3 rounds identically if Round 2 stopped at depth 3).
        close_lemmas(&mut vf, &adds, &subs);
        rf2.close_lemmas(&adds, &subs);
        assert_eq!(RefFacts::from_vf(&vf), rf2, "case {case} re-close");

        // Round 3b: unreferenced `add_const` and `add_ne` (simulating enum-tag
        // `Switch` arms) followed by referencing that value in `le`.
        let fresh_v = n_vals + 1000 + (case as u32);
        vf.add_const(fresh_v, 7);
        vf.add_ne(Term::Val(fresh_v + 1), Term::Const(3));
        let mut rf2b = RefFacts::from_vf(&vf);
        close_lemmas(&mut vf, &adds, &subs);
        rf2b.close_lemmas(&adds, &subs);
        assert_eq!(
            RefFacts::from_vf(&vf),
            rf2b,
            "case {case} unreferenced switch"
        );

        vf.add_le(Term::Val(fresh_v), Term::Val(0));
        let mut rf2c = RefFacts::from_vf(&vf);
        close_lemmas(&mut vf, &adds, &subs);
        rf2c.close_lemmas(&adds, &subs);
        assert_eq!(RefFacts::from_vf(&vf), rf2c, "case {case} newly referenced");

        // Round 3c: multiple `le` / `lt` / `ne` additions exercising combined
        // `dirty_since` delta filtering (<= 16 inserts) and overflow (> 16).
        let burst = if case % 2 == 0 { 2 } else { 20 };
        for i in 0..burst {
            let a = rand_term(&mut next);
            let b = rand_term(&mut next);
            match (case + i) % 3 {
                0 => vf.add_le(a, b),
                1 => vf.add_lt(a, b),
                _ => vf.add_ne(a, b),
            }
        }
        let mut rf2d = RefFacts::from_vf(&vf);
        close_lemmas(&mut vf, &adds, &subs);
        rf2d.close_lemmas(&adds, &subs);
        assert_eq!(
            RefFacts::from_vf(&vf),
            rf2d,
            "case {case} le/lt/ne delta burst {burst}"
        );

        // Round 4: intersect + forget_val must invalidate caches and re-close identically.
        let _ = vf.intersect(&vf2);
        vf.forget_val((next() as u32) % n_vals);
        let mut rf3 = RefFacts::from_vf(&vf);
        close_lemmas(&mut vf, &adds, &subs);
        rf3.close_lemmas(&adds, &subs);
        assert_eq!(RefFacts::from_vf(&vf), rf3, "case {case} post-intersect");

        // Spot-check query parity (`proves_le`, `proves_lt`, `has_ne`, `upper_const`).
        for _ in 0..20 {
            let qa = rand_term(&mut next);
            let qb = rand_term(&mut next);
            assert_eq!(
                vf.proves_le(qa, qb),
                rf3.proves_le(qa, qb),
                "case {case} le"
            );
            assert_eq!(
                vf.proves_lt(qa, qb),
                rf3.proves_lt(qa, qb),
                "case {case} lt"
            );
            assert_eq!(vf.has_ne(qa, qb), rf3.has_ne(qa, qb), "case {case} ne");
            assert_eq!(
                upper_const(&vf, qa),
                rf3.upper_const(qa),
                "case {case} upper"
            );
        }
    }
}

thread_local! {
    pub(super) static TRANS_EDGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Every successful guard adds one distinct edge. Only the first edge feeds
/// the final index proof. Revisiting every earlier edge per guard is quadratic.
#[test]
fn transitivity_work_scales_with_new_guards() {
    use std::fmt::Write;

    for n in [16, 32, 64] {
        let arguments = vec!["u64"; 2 * n].join(", ");
        let parameters = (0..2 * n)
            .map(|i| format!("v{i}: u64"))
            .collect::<Vec<_>>()
            .join(", ");
        let reject = n + 1;
        let access = n + 2;
        let mut guards = format!(
            "core v1\n\
             type t0 = own \"Words\" {{ cells: array 4 u64 }}\n\
             sig g0 = ({arguments}) -> (u64)\n\
             inst n0 = p@0/m/f [] []\n\
             fn f0 = n0 g0 {{\n  slot s0 = t0\n  addr a0 = s0 field 0 index v0 : u64\n\
             b0({parameters}):\n"
        );
        for i in 0..n {
            let comparison = 2 * n + i;
            writeln!(
                guards,
                "  v{comparison}: bool = le v{}, v{}",
                2 * i,
                2 * i + 1
            )
            .unwrap();
            writeln!(
                guards,
                "  branch v{comparison}, b{}, b{reject}\nb{}:",
                i + 1,
                i + 1
            )
            .unwrap();
        }
        let bound = 3 * n;
        let condition = bound + 1;
        for op in ["lt", "le"] {
            let source = format!(
                "{guards}  v{bound}: u64 = const 4\n  v{condition}: bool = {op} v1, v{bound}\n  \
                 branch v{condition}, b{access}, b{reject}\n\
                 b{reject}:\n  return v1\nb{access}:\n  live s0\n  address a0\n  dead s0\n  return v0\n}}\n"
            );
            let module = crate::text::parse(&source).unwrap();
            TRANS_EDGES.set(0);
            let result = crate::wf::module(&module);
            if op == "lt" {
                result.unwrap();
            } else {
                assert_eq!(
                    result.unwrap_err(),
                    format!("f0: b{access}: a0: index v0 not proven below inline array length 4")
                );
            }
            let visits = TRANS_EDGES.get();
            assert!(
                visits > 0 && visits <= 12 * n,
                "{n} guards ({op}): {visits} edge visits"
            );
        }
    }
}

#[test]
fn preop_helper_entries_require_closed_direct_uses() {
    for (extra, exported, open, proven) in [
        ("", false, false, true),
        ("  v4: ptr(fn g1) = fnref f1", false, false, false),
        ("", true, false, false),
        ("", false, true, false),
    ] {
        let mut m = crate::text::parse(&format!(
            "core v1
sig g0 = (u64, u64) -> (u64)
sig g1 = (u64) -> (u64)
inst n0 = app@1/example/entry [] []
inst n1 = app@1/example/advance [] []
fn f0 = n0 g0 {{
b0(v0: u64, v1: u64):
  v2: bool = lt v0, v1
  branch v2, b1, b2
b1:
  v3: u64 = call f1 g1 (v0)
{extra}
  return v3
b2:
  return v0
}}
fn f1 = n1 g1 {{
b0(v0: u64):
  stack_check
  v1: u64 = const 1
  v2: u64 = add v0, v1
  return v2
}}
"
        ))
        .unwrap();
        let roots = [FuncId(0), FuncId(1)];
        residue::specialize(
            &mut m,
            (!open).then_some(&roots[..1 + usize::from(exported)]),
        );
        assert_eq!(m.functions.len(), 2);
        let b = m.functions[1].body.as_ref().unwrap();
        assert_eq!(b.insts[0], Inst::StackCheck { fail: None });
        assert_eq!(
            matches!(
                b.insts[2],
                Inst::IntArith {
                    mode: ArithMode::Wrapping,
                    ..
                }
            ),
            proven
        );
    }
}

#[test]
fn preop_helper_needs_the_same_carrier_at_the_call() {
    for (actual, proven) in [("v0", true), ("v1", false)] {
        let m = crate::text::parse(&format!(
            r#"core v1
type t0 = own "Bytes" {{ items: seq u8 }}
sig g0 = (&view t0, &view t0, u64) -> (u8)
sig g1 = (&view t0, u64) -> (u8)
inst n0 = app@1/example/entry [] []
inst n1 = app@1/example/load [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = {actual} : t0
b0(v0: ptr(place t0), v1: ptr(place t0), v2: u64):
  address a0
  v3: u64 = read a0
  v4: u64 = const 32
  v5: u64 = add v2, v4
  v6: bool = le v5, v3
  branch v6, b1, b2
b1:
  address a1
  v7: u8 = call f1 g1 (&a1, v2)
  return v7
b2:
  v8: u8 = const 0
  return v8
}}
fn f1 = n1 g1 {{
  addr a0 = v0 : t0
  addr a1 = a0 field 0 seq len : u64
  addr a2 = v2 : t0
  addr a3 = a2 deref index v1 : u8
b0(v0: ptr(place t0), v1: u64):
  stack_check
  address a0
  v2: ptr(place t0) = pointer a0
  address a1
  v3: u64 = read a1
  v4: bool = lt v1, v3
  branch v4, b1, b2
b1:
  address a2
  address a3
  v5: u8 = read a3
  return v5
b2:
  raise bounds
}}
"#
        ))
        .unwrap();
        let mut guards = Vec::new();
        let planned = residue::specialize_with_report(&m, &[FuncId(0)], |row| {
            if row.function == FuncId(1) && row.kind == "guard" {
                guards.push((row.proven, row.reason));
            }
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(guards.len(), 1);
        assert_eq!(guards[0].0, proven, "{actual}: {guards:?}");
        assert_eq!(
            planned.signatures[planned.functions[1].signature.index()]
                .params
                .len(),
            if proven { 3 } else { 2 }
        );
    }
}
