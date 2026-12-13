//! Specialize the checked instruction at the point its operands have been proved.
use super::*;
use wf::facts::Removal as Rewrite;

fn decide(f: &Facts, s: &State, inst: &Inst) -> Option<Rewrite> {
    let b = f.b;
    match *inst {
        Inst::Compare {
            op, left, right, ..
        } => {
            if s.implies(f, left, op, right) {
                Some(Rewrite::Compare(true))
            } else if s.implies(f, left, domain::invert(op), right) {
                Some(Rewrite::Compare(false))
            } else {
                None
            }
        }
        Inst::Address { address, .. } => {
            let a = &b.addresses[address.index()];
            let &Step::Element(index) = a.steps.get(&b.pools.steps)?.last()? else {
                return None;
            };
            let bound = f.bounds[address.index()].last()?;
            // A raw index strides by the result place. It agrees with the
            // final array projection only when that element has this layout.
            let r = s.range(f, index)?;
            (a.ty == PlaceTy::Value(Ty::Scalar(bound.scalar?))
                && r.lo >= 0
                && r.hi < i128::from(bound.length))
            .then_some(Rewrite::Element(address))
        }
        Inst::Convert {
            result,
            flag: Some(_),
            operand,
            mode: ConvertMode::TryNarrow,
        } => {
            let proven = Interval::of(b.values[result.index()])?.contains(s.range(f, operand)?);
            proven.then_some(Rewrite::Narrow)
        }
        Inst::Binary {
            op: op @ (BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul),
            left,
            right,
            ..
        } => proven_arithmetic(f, s, op, left, right).then_some(Rewrite::Arithmetic),
        Inst::IntArith {
            flag: Some(_),
            op,
            mode: ArithMode::Checked,
            left,
            right,
            ..
        } => {
            let binary = match op {
                ArithOp::Add => BinaryOp::Add,
                ArithOp::Sub => BinaryOp::Sub,
                ArithOp::Mul => BinaryOp::Mul,
                ArithOp::Div => return None,
            };
            proven_arithmetic(f, s, binary, left, right).then_some(Rewrite::Arithmetic)
        }
        _ => None,
    }
}

pub(super) fn proven_arithmetic(
    f: &Facts,
    s: &State,
    op: BinaryOp,
    left: ValueId,
    right: ValueId,
) -> bool {
    domain::unchecked(
        f.b.values[left.index()],
        op,
        s.range(f, left),
        s.range(f, right),
        || s.implies(f, left, CompareOp::Ge, right),
    ) || s.fits(f, op, left, right)
}

pub(super) fn rewrite(b: &mut Body, mut edits: BTreeMap<usize, Rewrite>) {
    // Descriptors are shared by all evaluations of an AddressId. Narrow one
    // only when the last projection is safe at every instruction that uses it.
    let mut candidates = BTreeSet::new();
    let mut checked = BTreeSet::new();
    for (i, inst) in b.insts.iter().enumerate() {
        if let Inst::Address { address, .. } = inst {
            if matches!(edits.get(&i), Some(Rewrite::Element(_))) {
                candidates.insert(*address);
            } else {
                checked.insert(*address);
            }
        }
    }
    edits.retain(|_, edit| !matches!(edit, Rewrite::Element(address) if checked.contains(address)));
    for &address in candidates.difference(&checked) {
        let addr = &mut b.addresses[address.index()];
        let mut steps = addr.steps.get(&b.pools.steps).unwrap().to_vec();
        let last = steps.last_mut().unwrap();
        let Step::Element(index) = *last else {
            unreachable!("the array-element rewrite selects a terminal element step")
        };
        *last = Step::Index(index);
        addr.steps = PoolRange::push(&mut b.pools.steps, steps);
    }
    let mut old = std::mem::take(&mut b.insts)
        .into_iter()
        .zip(std::mem::take(&mut b.inst_anchors));
    let mut edits = edits.into_iter().peekable();
    for block in &mut b.blocks {
        let original = block.insts;
        let start = b.insts.len();
        for at in original.start..original.start + original.len {
            let (inst, anchor) = old.next().unwrap();
            let mut emit = |inst| {
                b.insts.push(inst);
                b.inst_anchors.push(anchor);
            };
            let Some((_, edit)) = edits.next_if(|(site, _)| *site == at as usize) else {
                emit(inst);
                continue;
            };
            match edit {
                Rewrite::Compare(known) => {
                    let Inst::Compare { result, .. } = inst else {
                        unreachable!("only a verified comparison can be folded")
                    };
                    emit(Inst::Const {
                        result,
                        bits: u64::from(known),
                    });
                }
                Rewrite::Arithmetic => {
                    let (result, flag, op, left, right) = match inst {
                        Inst::Binary {
                            result,
                            op,
                            left,
                            right,
                            ..
                        } => {
                            let op = match op {
                                BinaryOp::Add => ArithOp::Add,
                                BinaryOp::Sub => ArithOp::Sub,
                                BinaryOp::Mul => ArithOp::Mul,
                                _ => unreachable!(
                                    "the verifier admits only addition, subtraction and multiplication"
                                ),
                            };
                            (result, None, op, left, right)
                        }
                        Inst::IntArith {
                            result,
                            flag,
                            op,
                            left,
                            right,
                            ..
                        } => (result, flag, op, left, right),
                        _ => unreachable!(
                            "an arithmetic removal requires a checked binary or integer operation"
                        ),
                    };
                    emit(Inst::IntArith {
                        result,
                        flag: None,
                        op,
                        mode: ArithMode::Wrapping,
                        left,
                        right,
                    });
                    if let Some(result) = flag {
                        emit(Inst::Const { result, bits: 0 });
                    }
                }
                Rewrite::Narrow => {
                    let Inst::Convert {
                        result,
                        flag: Some(flag),
                        mut operand,
                        ..
                    } = inst
                    else {
                        unreachable!("a verified narrowing conversion has a success flag")
                    };
                    let (signed, width) = b.values[operand.index()].int().unwrap();
                    let (dest_signed, dest_width) = b.values[result.index()].int().unwrap();
                    let mode = if dest_width <= width {
                        ConvertMode::Truncate
                    } else {
                        if signed && !dest_signed {
                            let unsigned = match width {
                                8 => Scalar::U8,
                                16 => Scalar::U16,
                                32 => Scalar::U32,
                                _ => unreachable!("widening i64"),
                            };
                            let bits = ValueId(b.values.len() as u32);
                            b.values.push(Ty::Scalar(unsigned));
                            emit(Inst::Convert {
                                result: bits,
                                flag: None,
                                operand,
                                mode: ConvertMode::Truncate,
                            });
                            operand = bits;
                        }
                        ConvertMode::Widen
                    };
                    emit(Inst::Convert {
                        result,
                        flag: None,
                        operand,
                        mode,
                    });
                    emit(Inst::Const {
                        result: flag,
                        bits: 1,
                    });
                }
                Rewrite::Element(address) => {
                    let still_checked = b.addresses[address.index()]
                        .steps
                        .get(&b.pools.steps)
                        .unwrap()
                        .iter()
                        .any(|s| matches!(s, Step::Element(_)));
                    let Inst::Address { fail, .. } = inst else {
                        unreachable!(
                            "the checked instruction was selected for its address failure edge"
                        )
                    };
                    emit(Inst::Address {
                        address,
                        fail: fail.filter(|_| still_checked),
                    });
                }
            }
        }
        block.insts = PoolRange::new(start as u32, (b.insts.len() - start) as u32);
    }
}

/// `roots` names every external entry for a closed executable. Separately
/// linkable units admit the full parameter ranges of every function.
pub fn specialize(m: &mut Module, roots: Option<&[FuncId]>) {
    specialize_program(m, roots);
}

/// Keep the original site numbering. A mixed entry stays open even when a
/// private variant discharges its check for a subset of the calls.
pub fn specialize_with_report<E>(
    m: &Module,
    roots: &[FuncId],
    mut emit: impl FnMut(Check<'_>) -> Result<(), E>,
) -> Result<Module, E> {
    let mut planned = m.clone();
    let outcome = specialize_program(&mut planned, Some(roots));
    report(m, roots, |mut row| {
        outcome.explain(&mut row);
        emit(row)
    })?;
    Ok(planned)
}

fn specialize_program(m: &mut Module, roots: Option<&[FuncId]>) -> helpers::Outcome {
    checked("specialize input", || wf::module(m));
    let mut outcome = helpers::Outcome::default();
    plan(m, roots, &mut outcome);
    m.intern();
    checked("specialize output", || wf::specialized_module(m));
    outcome
}

/// Plan a separately emitted unit whose view results are already specialized.
pub fn specialize_unit(m: &mut Module, imported: &crate::extent::ViewImports) {
    checked("specialize_unit input", || {
        wf::specialized_unit(m, imported)
    });
    let edited = plan(m, None, &mut helpers::Outcome::default());
    let interned = m.intern();
    if edited || interned {
        checked("specialize_unit output", || {
            wf::specialized_unit(m, imported)
        });
    }
}

/// Producer law for the residue passes: a well-formed module stays well
/// formed. The compiler built this IR itself, so only checked builds (debug
/// assertions, which every compiler test run uses) re-verify it; a release
/// build trusts its own output.
pub(super) fn checked(pass: &str, verify: impl FnOnce() -> Result<(), String>) {
    if cfg!(debug_assertions)
        && let Err(e) = verify()
    {
        panic!("{pass}: {e}");
    }
}

fn plan(m: &mut Module, roots: Option<&[FuncId]>, outcome: &mut helpers::Outcome) -> bool {
    let Ok(recipes) = hirsel_core_layout::compute(&m.types) else {
        return false;
    };
    if let Some(roots) = roots {
        helpers::apply(m, roots, &recipes, outcome);
    }
    let mut edits = BTreeMap::<FuncId, BTreeMap<usize, Rewrite>>::new();
    bodies(
        m,
        roots,
        |_, _| (),
        |id, f, _, _, at, s| {
            if let Some(i) = at
                && let Some(change) = decide(f, s, &f.b.insts[i])
            {
                edits.entry(id).or_default().insert(i, change);
            }
            Ok::<(), std::convert::Infallible>(())
        },
    )
    .unwrap_or_else(|never| match never {});
    let mut changed = false;
    for (id, changes) in edits {
        let sig_id = m.functions[id.index()].signature;
        let original = m.functions[id.index()].body.as_ref().unwrap();
        let changes = wf::facts::verified_removals(
            m,
            &m.signatures[sig_id.index()],
            original,
            &recipes,
            changes,
        );
        if changes.is_empty() {
            continue;
        }
        let orig = original.clone();
        rewrite(m.functions[id.index()].body.as_mut().unwrap(), changes);
        let sig = &m.signatures[sig_id.index()];
        let body = m.functions[id.index()].body.as_ref().unwrap();
        if wf::facts::check_body_facts(m, sig, body, &recipes).is_err() {
            m.functions[id.index()].body = Some(orig);
        } else {
            changed = true;
        }
    }
    changed
}
