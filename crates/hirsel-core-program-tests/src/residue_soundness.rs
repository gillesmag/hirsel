//! Bug: residue drops an overflow check that can still fire, because of a wrong
//! `Interval::binary` arm, the wrong width, or an `implies` escape on a signed
//! type. Law: when `residue::unchecked` lets a checked `op` on `ty` run
//! wrapping, every `x ∈ a`, `y ∈ b` (with `x >= y` when the order fact is used)
//! succeeds under the evaluator's checked semantics (`int_binary`) and equals
//! the wrapping result. The oracle is the evaluator, never the planner.
//!
//! The planner rewrites only `Add`, `Sub` and `Mul` (`Inst::Binary` and checked
//! `Inst::IntArith`). Soundness only: a missed rewrite is not checked.
//!
//! At 8 bits (LLVM `ConstantRangeTest` pattern) every interval pairs with every
//! interval whose ends are near a boundary, and every member is checked by a
//! prefix-sum count of failing members. Wider types use a seeded sweep of
//! boundary intervals, checked at the corners and at seeded interior members.
use hirsel_core_eval::int_binary;
use hirsel_core_ir::residue::{Interval, unchecked};
use hirsel_core_ir::{BinaryOp, Scalar, Ty};

const OPS: [BinaryOp; 3] = [BinaryOp::Add, BinaryOp::Sub, BinaryOp::Mul];

fn width(t: Ty) -> u32 {
    t.int().unwrap().1
}

fn bits(t: Ty, x: i128) -> u64 {
    let w = width(t);
    let x = x as u64;
    if w == 64 { x } else { x & ((1 << w) - 1) }
}

/// Two's-complement wrapping at `t`, computed independently of the evaluator.
fn wrapping(t: Ty, op: BinaryOp, x: i128, y: i128) -> u64 {
    let exact = match op {
        BinaryOp::Add => x.wrapping_add(y),
        BinaryOp::Sub => x.wrapping_sub(y),
        BinaryOp::Mul => x.wrapping_mul(y),
        _ => unreachable!("not rewritten"),
    };
    bits(t, exact)
}

fn sound(t: Ty, op: BinaryOp, x: i128, y: i128) -> bool {
    int_binary(t, op, bits(t, x), bits(t, y)) == Some(wrapping(t, op, x, y))
}

fn interval(lo: i128, hi: i128) -> Interval {
    Interval { lo, hi }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// Uniform in `lo..=hi`.
    fn within(&mut self, lo: i128, hi: i128) -> i128 {
        let span = (hi - lo) as u128 + 1;
        lo + (u128::from(self.next()) % span) as i128
    }
}

/// Values a boundary bug turns on: the type's ends, zero, and the square root
/// of the range, where products start to overflow.
fn edges(range: Interval, t: Ty) -> Vec<i128> {
    let root = 1i128 << (width(t) / 2);
    let mut v: Vec<i128> = [0, 1, -1, root, -root, root - 1, 1 - root]
        .into_iter()
        .chain([range.lo, range.lo + 1, range.hi - 1, range.hi])
        .chain([range.hi / 2, range.hi / 2 + 1])
        .filter(|x| (range.lo..=range.hi).contains(x))
        .collect();
    v.sort();
    v.dedup();
    v
}

fn spans(points: &[i128]) -> Vec<Interval> {
    let mut out = vec![];
    for (i, &lo) in points.iter().enumerate() {
        for &hi in &points[i..] {
            out.push(interval(lo, hi));
        }
    }
    out
}

#[test]
fn residue_rewrites_are_sound_at_8_bits() {
    let mut failures = vec![];
    for t in [Ty::Scalar(Scalar::U8), Ty::Scalar(Scalar::I8)] {
        let range = Interval::of(t).unwrap();
        let n = (range.hi - range.lo + 1) as usize;
        let every: Vec<Interval> = spans(&(range.lo..=range.hi).collect::<Vec<_>>());
        let near = spans(&edges(range, t));
        for op in OPS {
            for ordered in [false, true] {
                // count[i][j]: failing members x < lo + i, y < lo + j.
                let mut count = vec![vec![0u32; n + 1]; n + 1];
                for i in 0..n {
                    for j in 0..n {
                        let (x, y) = (range.lo + i as i128, range.lo + j as i128);
                        let bad = (!ordered || x >= y) && !sound(t, op, x, y);
                        count[i + 1][j + 1] =
                            u32::from(bad) + count[i][j + 1] + count[i + 1][j] - count[i][j];
                    }
                }
                let at = |v: i128| (v - range.lo) as usize;
                let failing = |a: Interval, b: Interval| {
                    let (i0, i1, j0, j1) = (at(a.lo), at(a.hi) + 1, at(b.lo), at(b.hi) + 1);
                    count[i1][j1] + count[i0][j0] - count[i0][j1] - count[i1][j0]
                };
                let pairs = every
                    .iter()
                    .flat_map(|&a| near.iter().flat_map(move |&b| [(a, b), (b, a)]));
                for (a, b) in pairs {
                    if unchecked(t, op, Some(a), Some(b), || ordered) && failing(a, b) != 0 {
                        failures.push(format!("{t:?} {op:?} ordered={ordered} {a} {b}"));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} unsound rewrites, first {:?}",
        failures.len(),
        &failures[..failures.len().min(8)]
    );
}

#[test]
fn residue_rewrites_are_sound_at_wide_boundaries() {
    let mut rng = Rng(0x5eed_0068_a2a2);
    let mut failures = vec![];
    for s in [
        Scalar::U16,
        Scalar::I16,
        Scalar::U32,
        Scalar::I32,
        Scalar::U64,
        Scalar::I64,
    ] {
        let t = Ty::Scalar(s);
        let range = Interval::of(t).unwrap();
        let edges = edges(range, t);
        // An end is a boundary value, nudged by a small offset half the time.
        let mut end = |rng: &mut Rng| {
            let e = edges[rng.next() as usize % edges.len()];
            let nudged = if rng.next() % 2 == 0 {
                e + rng.within(-3, 3)
            } else {
                e
            };
            nudged.clamp(range.lo, range.hi)
        };
        for _ in 0..20_000 {
            let mut side = |rng: &mut Rng| {
                let (p, q) = (end(rng), end(rng));
                interval(p.min(q), p.max(q))
            };
            let (a, b) = (side(&mut rng), side(&mut rng));
            for op in OPS {
                for ordered in [false, true] {
                    if !unchecked(t, op, Some(a), Some(b), || ordered) {
                        continue;
                    }
                    let corners = [(a.lo, b.lo), (a.lo, b.hi), (a.hi, b.lo), (a.hi, b.hi)];
                    // With the order fact only members with x >= y occur.
                    let inside: Vec<_> = (0..16)
                        .filter_map(|_| {
                            let x = rng.within(a.lo, a.hi);
                            let top = if ordered { b.hi.min(x) } else { b.hi };
                            (top >= b.lo).then(|| (x, rng.within(b.lo, top)))
                        })
                        .collect();
                    let bad = corners
                        .into_iter()
                        .chain(inside)
                        .find(|&(x, y)| (!ordered || x >= y) && !sound(t, op, x, y));
                    if let Some((x, y)) = bad {
                        failures.push(format!(
                            "{s:?} {op:?} ordered={ordered} {a} {b} at ({x}, {y})"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} unsound rewrites, first {:?}",
        failures.len(),
        &failures[..failures.len().min(8)]
    );
}
