//! Optional proofs of the original instructions, including failures with no
//! subsequent memory access. No intervals or call summaries from the planner.
use super::*;
#[path = "cell.rs"]
mod cell;
#[path = "relations.rs"]
mod relations;
use crate::decode::{DecodeBudget, DecodeLimits, NESTING};
pub(super) use relations::verify_accesses;

/// The only choice of replacement data is the truth value of a comparison.
/// All operands, result ids and operations come from the original instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Removal {
    Compare(bool),
    Arithmetic,
    Narrow,
    Element(AddressId),
}

type Edits = BTreeMap<usize, Removal>;

pub(crate) fn verified_removals(
    m: &Module,
    sig: &Signature,
    b: &Body,
    recipes: &[RecipeRow],
    proposed: Edits,
) -> Edits {
    try_removals(m, sig, b, recipes, proposed).unwrap_or_default()
}

pub(crate) fn try_removals(
    m: &Module,
    sig: &Signature,
    b: &Body,
    recipes: &[RecipeRow],
    proposed: Edits,
) -> Result<Edits, Error> {
    // Separate from acceptance and deterministic across machines. Bound both
    // analysis storage and repeated visits to a component with many back edges.
    let budget = DecodeBudget::new(DecodeLimits {
        bytes: 8 << 20,
        members: 1 << 20,
        slots: 4096,
        depth: NESTING,
        deadline: None,
    });
    verify(m, sig, b, recipes, proposed, &budget.debit())
}

fn prepare(analysis: &mut Analysis<'_>) {
    let b = analysis.b;
    // Storage closure may assume that a defined sum succeeded. Even a future
    // AddDef can seed that closure. Remove the definitions *before solving*,
    // including on failure edges. Only transfer of a completed instruction or
    // a dominating clear flag can now supply a no-wrap fact.
    analysis.adds.clear();
    analysis.subs.clear();
    analysis.preop = true;
    for inst in &b.insts {
        if let Inst::IntArith {
            mode: ArithMode::Checked,
            op: ArithOp::Mul,
            left,
            right,
            result,
            flag: Some(flag),
        } = *inst
            && b.values[result.index()] == Ty::Scalar(Scalar::U64)
        {
            analysis.bool_exprs[flag.index()] = Some(BoolExpr::CheckedOverflow {
                op: ArithOp::Mul,
                left,
                right,
                result,
            });
        }
    }
}

fn verify(
    m: &Module,
    sig: &Signature,
    b: &Body,
    recipes: &[RecipeRow],
    mut proposed: Edits,
    debit: &Debit<'_>,
) -> Result<Edits, Error> {
    debit.charge_slots(b.insts.len())?;
    debit.charge_slots(b.blocks.len())?;
    debit.charge_slots(b.values.len())?;
    debit.charge_slots(b.addresses.len())?;
    debit.charge_members(b.pools.steps.len())?;
    debit.charge_members(b.pools.values.len())?;
    debit.charge_members(b.pools.arms.len())?;
    debit.charge_members(b.pools.args.len())?;
    debit.allocation::<(usize, Removal)>(proposed.len())?;
    debit.allocation::<Option<u32>>(m.types.len())?;
    let mut ats = Vec::new();
    let mut elements = Vec::new();
    debit.reserve(&mut ats, b.addresses.len())?;
    debit.reserve(&mut elements, b.addresses.len())?;
    for (i, a) in b.addresses.iter().enumerate() {
        let mut last = None;
        places::address(m, b, &mut ats, i, a, |v, len, ty| {
            last = match ty {
                FieldTy::Scalar(s) if a.ty == PlaceTy::Value(Ty::Scalar(*s)) => Some((v, len)),
                _ => None,
            };
        })
        .map_err(Error::Invalid)?;
        elements.push(last);
    }
    let roots = Roots::new(b, &ats, debit)?;
    let mut analysis = Analysis::new(m, sig, b, &ats, &roots, recipes, debit)?;
    prepare(&mut analysis);
    let available = relations::Available::new(b, debit)?;
    let weight = |st: &State| {
        st.val.le.pairs.len()
            + st.val.lt.pairs.len()
            + st.val.eq.len()
            + st.val.ne.len()
            + st.val.range_in.len()
            + st.val.no_wrap_add.len()
            + st.mem.carrier_words.len()
            + st.mem.slot_u64.len()
    };
    let mut verified = Edits::new();
    visit_entry_states(
        &analysis,
        b,
        debit,
        |bi, st| {
            let mut copies = 1usize;
            crate::ir::for_each_successor(b, bi, |_| copies += 1);
            let work = b.blocks[bi].insts.len as usize + 1 + weight(st);
            debit.charge_members(copies.saturating_mul(work))?;
            Ok(())
        },
        |bi, mut st| {
            let range = b.blocks[bi].insts;
            let start = range.start as usize;
            let Some((&last, _)) = proposed
                .range(start..start + range.len as usize)
                .next_back()
            else {
                return Ok(());
            };
            for i in start..=last {
                let inst = &b.insts[i];
                debit.charge_members(1)?;
                if let Some(edit) = proposed.remove(&i) {
                    debit.charge_members(weight(&st))?;
                    close_lemmas(&mut st.val, &[], &[]);
                    if !st.val.is_contradictory()
                        && (proves(b, &st.val, &elements, inst, edit)
                            || available.proves(b, &st.val, (bi, i - start), edit, debit)?
                            || (edit == Removal::Arithmetic && cell::proves(&analysis, i, debit)?))
                    {
                        verified.insert(i, edit);
                    }
                }
                analysis.step_inst(&mut st, inst);
            }
            Ok(())
        },
    )?;
    Ok(verified)
}

fn limits(ty: Ty) -> Option<(i128, i128)> {
    let (signed, width) = ty.int()?;
    let end = 1i128 << (width - u32::from(signed));
    Some((if signed { -end } else { 0 }, end - 1))
}

fn bounds(b: &Body, facts: &ValueFacts, v: ValueId) -> Option<(i128, i128)> {
    let ty = b.values[v.index()];
    let (lo, hi) = limits(ty)?;
    if let Some(bits) = facts.const_u64(v) {
        let raw = i128::from(bits) & (hi - lo);
        let k = if raw > hi { raw - (hi - lo + 1) } else { raw };
        return Some((k, k));
    }
    // Order facts are unsigned. A strict upper bound, even a dynamic
    // one, leaves room for at least one increment in the operand type.
    if lo != 0 {
        return Some((lo, hi));
    }
    let t = Term::Val(v.0);
    let mut max = upper_const(facts, t).map_or(hi, |k| hi.min(i128::from(k)));
    if facts.lt.right_of(t).any(|other| match other {
        Term::Const(k) => i128::from(k) <= hi,
        Term::Val(i) => b.values[i as usize] == ty,
    }) {
        max = max.min(hi - 1);
    }
    let min = facts
        .le
        .left_of(t)
        .filter_map(|x| match facts.canon(x) {
            Term::Const(k) => Some(i128::from(k)),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    (min <= max).then_some((min, max))
}

fn proves(
    body: &Body,
    facts: &ValueFacts,
    elements: &[Option<(ValueId, u64)>],
    inst: &Inst,
    edit: Removal,
) -> bool {
    let range = |v| bounds(body, facts, v);
    let arithmetic = |op, left: ValueId, right: ValueId| {
        let Some((lo, hi)) = limits(body.values[left.index()]) else {
            return false;
        };
        let (Some((a, b)), Some((c, d))) = (range(left), range(right)) else {
            return false;
        };
        match op {
            ArithOp::Add => a + c >= lo && b + d <= hi,
            ArithOp::Sub => {
                (a - d >= lo && b - c <= hi)
                    || (lo == 0 && facts.proves_le(Term::Val(right.0), Term::Val(left.0)))
            }
            ArithOp::Mul => [(a, c), (a, d), (b, c), (b, d)]
                .into_iter()
                .all(|(x, y)| x.checked_mul(y).is_some_and(|p| (lo..=hi).contains(&p))),
            ArithOp::Div => false,
        }
    };
    match (edit, inst) {
        (
            Removal::Arithmetic,
            &Inst::Binary {
                op, left, right, ..
            },
        ) => match op {
            BinaryOp::Add => arithmetic(ArithOp::Add, left, right),
            BinaryOp::Sub => arithmetic(ArithOp::Sub, left, right),
            BinaryOp::Mul => arithmetic(ArithOp::Mul, left, right),
            _ => false,
        },
        (
            Removal::Arithmetic,
            &Inst::IntArith {
                op,
                mode: ArithMode::Checked,
                flag: Some(_),
                left,
                right,
                ..
            },
        ) => arithmetic(op, left, right),
        (
            Removal::Narrow,
            &Inst::Convert {
                result,
                operand,
                mode: ConvertMode::TryNarrow,
                flag: Some(_),
            },
        ) => range(operand)
            .zip(limits(body.values[result.index()]))
            .is_some_and(|((a, b), (lo, hi))| lo <= a && b <= hi),
        (Removal::Element(id), &Inst::Address { address, .. }) if id == address => {
            let Some((v, len)) = elements[id.index()] else {
                return false;
            };
            let last = body.addresses[id.index()]
                .steps
                .get(&body.pools.steps)
                .and_then(|s| s.last());
            last == Some(&Step::Element(v))
                && range(v).is_some_and(|(lo, hi)| lo >= 0 && hi < i128::from(len))
        }
        (
            Removal::Compare(truth),
            &Inst::Compare {
                op, left, right, ..
            },
        ) => {
            let op = if truth { op } else { negate_cmp(op) };
            let (Some((a, b)), Some((c, d))) = (range(left), range(right)) else {
                return false;
            };
            let unsigned = matches!(body.values[left.index()].int(), Some((false, _)));
            let (x, y) = (Term::Val(left.0), Term::Val(right.0));
            let le = |x, y| x == y || unsigned && facts.proves_le(x, y);
            let lt = |x, y| unsigned && facts.proves_lt(x, y);
            match op {
                CompareOp::Lt => b < c || lt(x, y),
                CompareOp::Le => b <= c || le(x, y),
                CompareOp::Gt => a > d || lt(y, x),
                CompareOp::Ge => a >= d || le(y, x),
                CompareOp::Eq => (a == b && c == d && a == c) || le(x, y) && le(y, x),
                CompareOp::Ne => b < c || d < a || lt(x, y) || lt(y, x),
            }
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Removal::*;

    fn fixture(code: &str) -> Module {
        let m = crate::text::parse(&format!(
            "core v1
sig g0 = (u64, u64) -> (u64)
inst n0 = app@1/example/test [] []
fn f0 = n0 g0 {{
b0(v0: u64, v1: u64):
{code}
}}
"
        ))
        .unwrap();
        wf::module(&m).unwrap();
        m
    }

    fn check(m: &Module, edits: Edits) -> Edits {
        let b = m.functions[0].body.as_ref().unwrap();
        let recipes = hirsel_core_layout::compute(&m.types).unwrap();
        verified_removals(m, &m.signatures[0], b, &recipes, edits)
    }

    #[test]
    fn preop_rectangle_needs_strict_axes_and_a_completed_extent() {
        for (vertical, horizontal, pitch, expected) in [
            ("lt", "lt", "le", true),
            ("le", "lt", "le", false),
            ("lt", "le", "le", false),
            ("lt", "lt", "ge", false),
        ] {
            let m = crate::text::parse(&format!(
                "core v1
sig g0 = (u64, u64, u64, u64, u64, u64, u64) -> (u64)
inst n0 = app@1/example/offset [] []
fn f0 = n0 g0 {{
b0(v0: u64, v1: u64, v2: u64, v3: u64, v4: u64, v5: u64, v6: u64):
  v7: u64 = mul v1, v2
  v8: u64 = add v0, v7
  v9: bool = le v8, v6
  branch v9, b1, b5
b1:
  v10: bool = {vertical} v3, v1
  branch v10, b2, b5
b2:
  v11: bool = {horizontal} v5, v4
  branch v11, b3, b5
b3:
  v12: bool = {pitch} v4, v2
  branch v12, b4, b5
b4:
  v13: u64 = mul v2, v3
  v14: u64 = add v13, v0
  v15: u64 = add v14, v5
  v16: bool = lt v15, v6
  return v15
b5:
  return v0
}}
"
            ))
            .unwrap();
            wf::module(&m).unwrap();
            let edits = check(
                &m,
                Edits::from([
                    (0, Arithmetic),
                    (1, Arithmetic),
                    (6, Arithmetic),
                    (7, Arithmetic),
                    (8, Arithmetic),
                    (9, Compare(true)),
                ]),
            );
            assert!(!edits.contains_key(&0));
            assert!(!edits.contains_key(&1));
            assert!(edits.contains_key(&6));
            assert!(edits.contains_key(&7));
            assert_eq!(edits.contains_key(&8), vertical == "lt" && pitch == "le");
            assert_eq!(edits.contains_key(&9), expected);
        }
    }

    #[test]
    fn preop_row_end_inside_a_larger_span() {
        let m = crate::text::parse(
            "core v1
sig g0 = (u64, u64, u64, u64, u64, u64, u64) -> (u64)
inst n0 = app@1/example/offset [] []
fn f0 = n0 g0 {
b0(v0: u64, v1: u64, v2: u64, v3: u64, v4: u64, v5: u64, v6: u64):
  v7: u64 = add v1, v6
  v8: bool = gt v7, v0
  branch v8, b4, b1
b1:
  v9: u64 = mul v2, v3
  v10: u64 = add v9, v5
  v11: bool = gt v10, v6
  branch v11, b4, b2
b2:
  v12: bool = ge v4, v5
  branch v12, b4, b3
b3:
  v13: u64 = add v1, v9
  v14: u64 = add v13, v4
  v15: bool = lt v14, v0
  return v14
b4:
  return v0
}
",
        )
        .unwrap();
        wf::module(&m).unwrap();
        let edits = Edits::from([(6, Arithmetic), (7, Arithmetic), (8, Compare(true))]);
        assert_eq!(check(&m, edits.clone()), edits);
    }

    #[test]
    fn preop_private_counter_checks_every_back_edge() {
        for (reset, safe) in [("store a0, v1", true), ("store a0, v0", false), ("", false)] {
            let mut m = crate::text::parse(&format!(
                "core v1
sig g0 = (u64) -> (u64)
inst n0 = app@1/example/cycle [] []
fn f0 = n0 g0 {{
  slot s0 = u64
  addr a0 = s0 : u64
b0(v0: u64):
  live s0
  address a0
  v1: u64 = const 0
  v2: u64 = const 1
  v3: u64 = const 8
  store a0, v1
  jump b1(v1)
b1(v4: u64):
  v5: bool = lt v4, v0
  branch v5, b2, b5
b2:
  v6: u64 = read a0
  v7: u64 = add v6, v2
  store a0, v7
  v8: u64 = read a0
  v9: bool = eq v8, v3
  branch v9, b3, b4
b3:
  {reset}
  jump b4
b4:
  step
  v10: u64 = add v4, v2
  jump b1(v10)
b5:
  v11: u64 = read a0
  dead s0
  return v11
}}
"
            ))
            .unwrap();
            wf::module(&m).unwrap();
            assert_eq!(
                check(&m, Edits::from([(8, Arithmetic)])).contains_key(&8),
                safe
            );
            residue::specialize(&mut m, None);
            let b = m.functions[0].body.as_ref().unwrap();
            assert_eq!(
                matches!(
                    b.insts[8],
                    Inst::IntArith {
                        mode: ArithMode::Wrapping,
                        ..
                    }
                ),
                safe
            );
        }
    }

    #[test]
    fn preop_product_needs_a_completed_bound_and_strict_index_for_the_stride() {
        for (cmp, strict) in [("lt", true), ("le", false)] {
            let code = format!(
                "  v2: u64 = const 7
  v3: u64, v4: bool = checked_mul v1, v2
  v5: bool = {cmp} v0, v2
  branch v5, b1, b3
b1:
  v6: u64, v7: bool = checked_mul v0, v1
  branch v4, b3, b2
b2:
  v8: u64 = mul v0, v1
  v9: bool = le v8, v3
  v10: u64 = add v1, v8
  v11: bool = le v10, v3
  return v10
b3:
  return v0"
            );
            let mut m = fixture(&code);
            let mut want = Edits::from([(4, Arithmetic), (5, Compare(true))]);
            if strict {
                want.extend([(6, Arithmetic), (7, Compare(true))]);
            }
            let proposed = Edits::from([
                (1, Arithmetic),
                (3, Arithmetic),
                (4, Arithmetic),
                (5, Compare(true)),
                (6, Arithmetic),
                (7, Compare(true)),
            ]);
            assert_eq!(check(&m, proposed), want);
            residue::specialize(&mut m, None);
            let b = m.functions[0].body.as_ref().unwrap();
            assert!(matches!(
                b.insts[4],
                Inst::IntArith {
                    mode: ArithMode::Wrapping,
                    ..
                }
            ));
            assert_eq!(
                matches!(
                    b.insts[6],
                    Inst::IntArith {
                        mode: ArithMode::Wrapping,
                        ..
                    }
                ),
                strict
            );
        }
    }

    #[test]
    fn preop_counted_steps_require_room_on_the_taken_edge() {
        for (stride, stop, safe) in [
            (1, u64::MAX, true),
            (32, u64::MAX - 31, true),
            (32, u64::MAX - 30, false),
        ] {
            let mut m = fixture(&format!(
                "  v2: u64 = const {stride}
  v3: u64 = const {stop}
  v4: bool = le v1, v3
  branch v4, b1(v0), b3
b1(v5: u64):
  v6: bool = lt v5, v1
  branch v6, b2, b3
b2:
  step
  v7: u64 = add v5, v2
  jump b1(v7)
b3:
  return v0"
            ));
            assert_eq!(
                check(&m, Edits::from([(5, Arithmetic)])).contains_key(&5),
                safe
            );
            residue::specialize(&mut m, None);
            let b = m.functions[0].body.as_ref().unwrap();
            assert!(matches!(b.insts[4], Inst::Step { .. }));
            assert_eq!(
                matches!(
                    b.insts[5],
                    Inst::IntArith {
                        mode: ArithMode::Wrapping,
                        ..
                    }
                ),
                safe
            );
        }
    }

    #[test]
    fn preop_dynamic_span_and_shifted_start_use_only_remaining_room() {
        let m = fixture(
            "  v2: u64 = const 4
  v3: u64 = sub v1, v0
  v4: bool = le v2, v3
  branch v4, b1, b2
b1:
  v5: u64 = sub v3, v2
  v6: u64 = add v0, v2
  v7: u64 = add v6, v5
  v8: bool = le v7, v1
  v9: u64 = add v7, v2
  return v9
b2:
  return v0",
        );
        let mut edits = Edits::from([
            (3, Arithmetic),
            (4, Arithmetic),
            (5, Arithmetic),
            (6, Compare(true)),
        ]);
        let want = edits.clone();
        edits.insert(7, Arithmetic);
        assert_eq!(check(&m, edits), want);
    }

    #[test]
    fn preop_does_not_assume_success_or_the_requested_truth() {
        let m = fixture(
            "  v2: u64 = const 32
  v3: u64 = add v0, v2
  v4: bool = le v3, v1
  branch v4, b1, b2
b1:
  v5: bool = le v3, v1
  v6: bool = lt v3, v1
  return v3
b2:
  v7: bool = le v3, v1
  return v0",
        );
        let proposals = Edits::from([
            (1, Arithmetic),
            (2, Compare(true)),
            (3, Compare(true)),
            (4, Compare(true)),
            (5, Compare(false)),
        ]);
        assert_eq!(
            check(&m, proposals),
            Edits::from([(3, Compare(true)), (5, Compare(false))])
        );
        assert!(check(&m, Edits::from([(3, Compare(false)), (5, Compare(true))])).is_empty());
    }

    #[test]
    fn preop_checks_flags_and_failing_arithmetic_before_transfer() {
        let m = fixture(
            "  v2: u64 = const 2
  v3: u64, v4: bool = checked_add v0, v2
  v5: u64, v6: bool = checked_mul v0, v2
  v7: u64, v8: bool = checked_sub v0, v1
  v9: u8, v10: bool = try_narrow v0
  v11: u64 = sub v0, v1
  v12: u64 = sub v0, v1
  v13: u64 = mul v0, v2
  return v13",
        );
        let mut edits = Edits::from([(4, Narrow)]);
        edits.extend([1, 2, 3, 5, 6, 7].map(|i| (i, Arithmetic)));
        assert_eq!(check(&m, edits), Edits::from([(6, Arithmetic)]));
    }

    #[test]
    fn preop_discards_partial_proofs_on_exhaustion() {
        let m = fixture(
            "  v2: u64 = const 2
  v3: u64 = mul v2, v2
  v4: u64 = add v2, v2
  return v4",
        );
        let b = m.functions[0].body.as_ref().unwrap();
        let edits = Edits::from([(1, Arithmetic), (2, Arithmetic)]);
        assert_eq!(check(&m, edits.clone()), edits);
        let budget = DecodeBudget::new(DecodeLimits {
            // Fund setup, propagation and replay through the first proposal.
            bytes: 1 << 20,
            members: b.pools.values.len() + 6,
            slots: 128,
            depth: NESTING,
            deadline: None,
        });
        assert!(matches!(
            verify(&m, &m.signatures[0], b, &[], edits, &budget.debit()),
            Err(Error::Limit(crate::decode::DecodeLimit::Members { .. }))
        ));
    }

    #[test]
    fn preop_join_requires_every_path_and_preserves_safe_edits() {
        let mut m = fixture(
            "  v2: u64 = const 32
  v3: bool = lt v0, v2
  branch v3, b1, b2
b1:
  v4: u64 = add v0, v2
  v5: u64, v6: bool = checked_mul v0, v2
  v7: u8, v8: bool = try_narrow v0
  jump b2
b2:
  v9: u64 = add v0, v2
  return v9",
        );
        let edits = Edits::from([(2, Arithmetic), (3, Arithmetic), (4, Narrow)]);
        let mut proposals = edits.clone();
        proposals.insert(5, Arithmetic);
        assert_eq!(check(&m, proposals), edits);
        residue::specialize(&mut m, None);
        let insts = &m.functions[0].body.as_ref().unwrap().insts;
        assert!(matches!(
            insts[2],
            Inst::IntArith {
                mode: ArithMode::Wrapping,
                ..
            }
        ));
        assert!(matches!(
            insts[4],
            Inst::Const {
                result: ValueId(6),
                bits: 0
            }
        ));
        assert!(matches!(
            insts[6],
            Inst::Const {
                result: ValueId(8),
                bits: 1
            }
        ));
        assert!(matches!(
            insts[7],
            Inst::Binary {
                op: BinaryOp::Add,
                ..
            }
        ));
    }
    #[test]
    fn preop_rejects_self_proof_and_loop_carried_success() {
        // Seeding the future sum would imply v0 < v3 and hence leave
        // room for the very increment being checked.
        let m = fixture(
            "  v2: u64 = const 1
  v3: u64 = add v0, v2
  v4: u64 = add v0, v2
  return v4",
        );
        assert_eq!(
            check(&m, Edits::from([(1, Arithmetic), (2, Arithmetic)])),
            Edits::from([(2, Arithmetic)])
        );
        let m = fixture(
            "  v2: u64 = const 1
  v3: u64 = const 0
  jump b1(v3)
b1(v4: u64):
  v5: u64 = add v4, v2
  v6: bool = le v5, v0
  branch v6, b2, b3
b2:
  step
  jump b1(v5)
b3:
  return v5",
        );
        assert!(check(&m, Edits::from([(2, Arithmetic)])).is_empty());
    }

    #[test]
    fn preop_cursor_reloads_require_an_unchanged_exclusive_root() {
        let m = crate::text::parse(
            r#"core v1
sig g0 = (&mut u64, u64) -> (u64)
sig g1 = (&mut u64) -> ()
inst n0 = app@1/example/advance [] []
inst n1 = app@1/example/change [] []
fn f0 = n0 g0 {
  addr a0 = v0 : u64
  addr a1 = v0 : u64
b0(v0: ptr(place u64), v1: u64):
  address a0
  v2: u64 = read a0
  v3: u64 = const 8
  v4: u64 = add v2, v3
  address a1
  v5: u64 = read a1
  v6: u64 = add v5, v3
  store a0, v1
  v7: u64 = read a1
  v8: u64 = add v7, v3
  call f1 g1 (&a0)
  v9: u64 = read a1
  v10: u64 = add v9, v3
  return v10
}
fn f1 = n1 g1 {
  addr a0 = v0 : u64
b0(v0: ptr(place u64)):
  address a0
  v1: u64 = const 18446744073709551615
  store a0, v1
  return
}
"#,
        )
        .unwrap();
        wf::module(&m).unwrap();
        let proposals = [3, 6, 9, 12].into_iter().map(|i| (i, Arithmetic)).collect();
        assert_eq!(check(&m, proposals), Edits::from([(6, Arithmetic)]));
    }

    #[test]
    fn preop_requires_the_current_header_after_a_mutable_call() {
        let m = crate::text::parse(
            r#"core v1
type t0 = own "List" { items: seq u64 }
sig g0 = (&mut t0, &view t0, u64) -> ()
sig g1 = (&mut t0) -> ()
inst n0 = app@1/example/test [] []
inst n1 = app@1/example/reset [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v1 field 0 seq len : u64
  addr a2 = v0 : t0
b0(v0: ptr(place t0), v1: ptr(place t0), v2: u64):
  address a0
  v3: u64 = read a0
  v4: bool = lt v2, v3
  branch v4, b1, b2
b1:
  address a0
  v5: u64 = read a0
  v6: bool = lt v2, v5
  address a1
  v7: u64 = read a1
  v8: bool = lt v2, v7
  address a2
  call f1 g1 (&a2)
  address a0
  v9: u64 = read a0
  v10: bool = lt v2, v9
  return
b2:
  return
}
fn f1 = n1 g1 {
  addr a0 = v0 field 0 seq len : u64
b0(v0: ptr(place t0)):
  address a0
  v1: u64 = const 0
  store a0, v1
  return
}
"#,
        )
        .unwrap();
        wf::module(&m).unwrap();
        let edits = Edits::from([5, 8, 13].map(|i| (i, Compare(true))));
        assert_eq!(check(&m, edits), Edits::from([(5, Compare(true))]));
    }

    #[test]
    fn preop_element_needs_strict_containment_at_each_evaluation() {
        let mut m = crate::text::parse(
            r#"core v1
type t0 = own "Row" { cells: array 4 u64 }
sig g0 = (&view t0, u64) -> ()
inst n0 = app@1/example/test [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 element v1 : u64
b0(v0: ptr(place t0), v1: u64):
  v2: u64 = const 4
  v3: bool = lt v1, v2
  branch v3, b1, b2
b1:
  address a0
  return
b2:
  address a0
  return
}
"#,
        )
        .unwrap();
        wf::module(&m).unwrap();
        let step = Element(AddressId(0));
        assert_eq!(
            check(&m, Edits::from([(2, step), (3, step)])),
            Edits::from([(2, step)])
        );
        residue::specialize(&mut m, None);
        let b = m.functions[0].body.as_ref().unwrap();
        assert_eq!(
            b.addresses[0].steps.get(&b.pools.steps).unwrap().last(),
            Some(&Step::Element(ValueId(1)))
        );
    }
    #[test]
    fn preop_wide_products_and_additions_fail_closed() {
        let m = fixture(
            "  v2: u64 = const 18446744073709551615
  v3: u64 = const 1
  v4: u64, v5: bool = checked_mul v2, v2
  v6: u64, v7: bool = checked_add v2, v3
  v8: u64, v9: bool = checked_mul v2, v3
  return v8",
        );
        let proposals = Edits::from([2, 3, 4].map(|i| (i, Arithmetic)));
        assert_eq!(check(&m, proposals), Edits::from([(4, Arithmetic)]));
    }

    #[test]
    fn preop_matches_machine_arithmetic_at_every_byte_pair() {
        for scalar in [Scalar::U8, Scalar::I8] {
            let b = Body {
                values: vec![Ty::Scalar(scalar); 3],
                ..Body::default()
            };
            for a in 0..=u8::MAX {
                for c in 0..=u8::MAX {
                    let mut facts = ValueFacts::default();
                    facts.add_const(0, a.into());
                    facts.add_const(1, c.into());
                    let (x, y) = (a as i8, c as i8);
                    for (op, unsigned, signed) in [
                        (BinaryOp::Add, a.checked_add(c), x.checked_add(y)),
                        (BinaryOp::Sub, a.checked_sub(c), x.checked_sub(y)),
                        (BinaryOp::Mul, a.checked_mul(c), x.checked_mul(y)),
                    ] {
                        let inst = Inst::Binary {
                            op,
                            result: ValueId(2),
                            left: ValueId(0),
                            right: ValueId(1),
                            fail: None,
                        };
                        let fits = if scalar == Scalar::U8 {
                            unsigned.is_some()
                        } else {
                            signed.is_some()
                        };
                        assert_eq!(
                            proves(&b, &facts, &[], &inst, Arithmetic),
                            fits,
                            "{scalar:?}: {a} {op:?} {c}"
                        );
                    }
                }
            }
        }
    }
}
