use super::body::{Facts, State};
use super::{Interval, domain::invert};
use crate::*;

fn value(f: &Facts, v: ValueId) -> String {
    match f.def(v) {
        Some(Inst::Const { bits, .. }) => Interval::literal(*bits, f.b.values[v.index()])
            .map_or_else(|| format!("v{}", v.0), |r| r.lo.to_string()),
        Some(Inst::Read { address, .. }) => {
            let a = &f.b.addresses[address.index()];
            match a.steps.get(&f.b.pools.steps).unwrap().last() {
                Some(Step::Seq(word)) => format!("{word:?}(a{})", address.0),
                _ => format!("load(a{}, v{})", address.0, v.0),
            }
        }
        Some(Inst::Call { call }) if capacity(f, v) => format!("capacity(call{})", call.0),
        _ => format!("v{}", v.0),
    }
}

fn capacity(f: &Facts, v: ValueId) -> bool {
    match f.def(v) {
        Some(Inst::Call { call }) => matches!(
            f.b.calls[call.index()].callee,
            Callee::Runtime(RtOp::ByteCapacity { .. })
        ),
        Some(Inst::Read { address, .. }) => {
            f.b.addresses[address.index()]
                .steps
                .get(&f.b.pools.steps)
                .unwrap()
                .last()
                == Some(&Step::Seq(SeqWord::Cap))
        }
        _ => false,
    }
}

fn expr(f: &Facts, v: ValueId) -> String {
    match f.def(v) {
        Some(Inst::Binary {
            op, left, right, ..
        }) => format!("({} {op:?} {})", value(f, *left), value(f, *right)),
        Some(Inst::IntArith {
            op,
            left,
            right,
            result,
            ..
        }) if *result == v => format!("({} {op:?} {})", value(f, *left), value(f, *right)),
        _ => value(f, v),
    }
}

fn comparison(op: CompareOp) -> &'static str {
    match op {
        CompareOp::Le => "<=",
        CompareOp::Lt => "<",
        CompareOp::Gt => ">",
        CompareOp::Ge => ">=",
        CompareOp::Eq => "==",
        CompareOp::Ne => "!=",
    }
}

fn arithmetic(s: &State, f: &Facts, op: BinaryOp, left: ValueId, right: ValueId) -> (bool, String) {
    let ty = f.b.values[left.index()];
    let range = Interval::of(ty).unwrap();
    let a = s.range(f, left).unwrap();
    let b = s.range(f, right).unwrap();
    let (proven, condition) = match op {
        BinaryOp::Shl | BinaryOp::Shr => {
            let width = ty.int().unwrap().1;
            (
                b.lo >= 0 && b.hi < i128::from(width),
                format!("0 <= {} < {width}", value(f, right)),
            )
        }
        BinaryOp::Div | BinaryOp::Rem => {
            let nonzero = b.lo > 0 || b.hi < 0;
            let no_overflow =
                op == BinaryOp::Rem || range.lo == 0 || a.lo > range.lo || b.lo > -1 || b.hi < -1;
            (
                nonzero && no_overflow,
                format!(
                    "{} != 0{}",
                    value(f, right),
                    if op == BinaryOp::Div && range.lo < 0 {
                        " and operands exclude (MIN, -1)"
                    } else {
                        ""
                    }
                ),
            )
        }
        _ => (
            super::planner::proven_arithmetic(f, s, op, left, right),
            format!("{} {op:?} {} in {range}", value(f, left), value(f, right)),
        ),
    };
    (proven, condition)
}

// Word and slice guards require every conjunct, including the clear
// carry flag. Leave disjunctions without a forced truth value open.
fn predicate(f: &Facts, s: &State, v: ValueId, truth: bool, depth: u8) -> bool {
    if depth == 0 {
        return false;
    }
    match f.def(v) {
        Some(&Inst::Compare {
            op, left, right, ..
        }) => s.implies(f, left, if truth { op } else { invert(op) }, right),
        Some(&Inst::Unary {
            op: UnaryOp::Not,
            operand,
            ..
        }) => predicate(f, s, operand, !truth, depth - 1),
        Some(&Inst::Binary {
            op, left, right, ..
        }) if matches!(
            (op, truth),
            (BinaryOp::BitAnd, true) | (BinaryOp::BitOr, false)
        ) =>
        {
            predicate(f, s, left, truth, depth - 1) && predicate(f, s, right, truth, depth - 1)
        }
        Some(&Inst::IntArith {
            op: ArithOp::Add,
            mode: ArithMode::Checked,
            flag: Some(flag),
            left,
            right,
            ..
        }) if !truth && flag == v => {
            super::planner::proven_arithmetic(f, s, BinaryOp::Add, left, right)
        }
        _ => false,
    }
}

pub(super) fn at<E>(
    f: &Facts,
    s: &State,
    block: usize,
    site: Option<usize>,
    failures: &failure::Failures,
    mut row: impl FnMut(&'static str, bool, String) -> Result<(), E>,
) -> Result<(), E> {
    let b = f.b;
    let Some(at) = site else {
        match b.terminators[block] {
            Terminator::Branch { condition, yes, no } => {
                let edge = |id: EdgeId| &b.edges[id.index()];
                let raise = |id| {
                    matches!(
                        b.terminators[edge(id).target.index()],
                        Terminator::Raise { .. }
                    )
                };
                let cold_yes = edge(yes).cold;
                let cold_no = edge(no).cold;
                let ok_yes = !(cold_yes || raise(yes));
                let guard = cold_yes || cold_no || raise(yes) || raise(no);
                if let Some(&Inst::Compare {
                    op, left, right, ..
                }) = f.def(condition)
                {
                    let op = if ok_yes { op } else { invert(op) };
                    let evidence = s.implies(f, left, op, right);
                    let opposite = !guard && s.implies(f, left, invert(op), right);
                    let op = if opposite { invert(op) } else { op };
                    let rhs = expr(f, right);
                    let cap = capacity(f, right);
                    let kind = if cap && guard {
                        "capacity"
                    } else if guard {
                        "guard"
                    } else {
                        "branch"
                    };
                    let fact = format!(
                        "{} {} {}{}",
                        expr(f, left),
                        comparison(op),
                        rhs,
                        if cap && guard {
                            "; pre-loop reservation covers append width times block count"
                        } else {
                            ""
                        }
                    );
                    row(kind, evidence || opposite, fact)?;
                } else if let Some(&Inst::Convert {
                    result,
                    operand,
                    flag: Some(flag),
                    mode: ConvertMode::TryNarrow,
                }) = f.def(condition)
                    && flag == condition
                {
                    let target = b.values[result.index()];
                    let proven = s
                        .range(f, operand)
                        .zip(Interval::of(target))
                        .is_some_and(|(r, t)| t.contains(r));
                    row(
                        "conversion-branch",
                        proven,
                        format!("{} representable as {target:?}", value(f, operand)),
                    )?;
                } else {
                    row(
                        if guard { "guard" } else { "branch" },
                        guard && predicate(f, s, condition, ok_yes, 8),
                        format!(
                            "{} takes {} edge",
                            value(f, condition),
                            if ok_yes { "true" } else { "false" }
                        ),
                    )?;
                }
            }
            Terminator::Raise { cause, .. } => {
                row("raise", false, format!("exclude path to {cause:?}"))?
            }
            Terminator::Switch { value: v, .. } => {
                row("switch", false, format!("known case of {}", value(f, v)))?
            }
            _ => {}
        }
        return Ok(());
    };
    match b.insts[at] {
        Inst::Address { address, .. } => {
            for bound in &f.bounds[address.index()] {
                let (v, len) = (bound.index, bound.length);
                let r = s.range(f, v).unwrap();
                row(
                    "inline-bounds",
                    r.lo >= 0 && r.hi < i128::from(len),
                    if let Some((lo, hi)) = f.partition_index(s, v) {
                        format!(
                            "{} <= v{} < {} <= {len}; known index {r}",
                            value(f, lo),
                            v.0,
                            value(f, hi)
                        )
                    } else {
                        format!("0 <= {} < {len}; known {r}", expr(f, v))
                    },
                )?;
            }
        }
        Inst::Convert {
            result,
            operand,
            mode: ConvertMode::TryNarrow,
            ..
        } => {
            if let (Some(to), Some(from)) =
                (Interval::of(b.values[result.index()]), s.range(f, operand))
            {
                let condition = if to.lo <= from.lo && from.hi > to.hi {
                    format!("{} <= {}", value(f, operand), to.hi)
                } else if from.hi <= to.hi && from.lo < to.lo {
                    format!("{} >= {}", value(f, operand), to.lo)
                } else {
                    format!("{} in {to}", value(f, operand))
                };
                row(
                    "narrow",
                    to.contains(from),
                    format!(
                        "{condition}; known {from}{}",
                        if b.blocks[0]
                            .params
                            .get(&b.pools.values)
                            .unwrap()
                            .contains(&operand)
                        {
                            "; requires this range at every call or external entry"
                        } else if matches!(f.def(operand), Some(Inst::Read { .. })) {
                            "; requires a range on the loaded value"
                        } else {
                            ""
                        }
                    ),
                )?;
            } else {
                row(
                    "narrow",
                    false,
                    format!(
                        "{} representable as {:?}",
                        value(f, operand),
                        b.values[result.index()]
                    ),
                )?;
            }
        }
        Inst::Convert {
            operand,
            mode: ConvertMode::FloatToInt,
            ..
        } => row(
            "conversion",
            false,
            format!(
                "{} finite and truncated value representable",
                value(f, operand)
            ),
        )?,
        Inst::IntArith {
            mode: ArithMode::Checked,
            op,
            left,
            right,
            ..
        } => {
            let op = match op {
                ArithOp::Add => BinaryOp::Add,
                ArithOp::Sub => BinaryOp::Sub,
                ArithOp::Mul => BinaryOp::Mul,
                ArithOp::Div => BinaryOp::Div,
            };
            let (ok, fact) = arithmetic(s, f, op, left, right);
            row("checked-arithmetic", ok, fact)?;
        }
        Inst::Binary {
            op, left, right, ..
        } if op.can_fail(b.values[left.index()]) => {
            let (ok, fact) = arithmetic(s, f, op, left, right);
            row("arithmetic", ok, fact)?;
        }
        Inst::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } if b.insts[at].can_fail(b) => {
            let ty = Interval::of(b.values[operand.index()]).unwrap();
            row(
                "negate",
                s.range(f, operand).unwrap().lo > ty.lo,
                format!("{} != {}", value(f, operand), ty.lo),
            )?;
        }
        Inst::Step { .. } => row(
            "step",
            false,
            "remaining step reservation covers this step".into(),
        )?,
        Inst::StackCheck { .. } => {
            row("stack", false, "available stack covers callee frame".into())?
        }
        Inst::Call { call } => {
            let c = &b.calls[call.index()];
            if b.insts[at].can_fail(b) {
                let proven = matches!(c.callee,Callee::Direct(g) if !failures.may_fail[g.index()]);
                row(
                    "call-status",
                    proven,
                    format!("{:?} cannot raise", c.callee),
                )?;
            }
        }
        Inst::Grow { .. }
        | Inst::Alloc { .. }
        | Inst::FrameAdmit { .. }
        | Inst::LimitEnter { .. } => row(
            "admission",
            false,
            "remaining allocation budget covers requested charge".into(),
        )?,
        Inst::Simd { op, .. } if op.can_fail() => row(
            "simd",
            false,
            format!("all lanes satisfy {op:?} preconditions"),
        )?,
        Inst::Drop { .. } | Inst::SeqTruncate { .. } => {
            row("drop", false, "drop and finalizers cannot raise".into())?
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn reason(
    f: &Facts,
    kind: &str,
    at: Option<usize>,
    boundary: Option<&'static str>,
) -> &'static str {
    match kind {
        "arithmetic" | "checked-arithmetic" => match at.map(|i| &f.b.insts[i]) {
            Some(
                Inst::Binary {
                    op: BinaryOp::Div | BinaryOp::Rem,
                    ..
                }
                | Inst::IntArith {
                    op: ArithOp::Div, ..
                },
            ) => "division preconditions unproven",
            Some(Inst::Binary {
                op: BinaryOp::Shl | BinaryOp::Shr,
                ..
            }) => "shift count may exceed width",
            _ => "non-wrap unproven before operation",
        },
        "guard" | "inline-bounds" | "capacity" => {
            boundary.unwrap_or("missing bound for the current storage version")
        }
        "branch" | "switch" => "outcome depends on input",
        "call-status" => "callee may propagate a failure",
        "step" | "stack" | "admission" => "remaining runtime budget unknown",
        "narrow" | "conversion" | "conversion-branch" => "source range may exceed destination",
        "raise" => "failure path not excluded",
        "negate" => "minimum signed value not excluded",
        "drop" => "cleanup may fail",
        _ => "precondition unproven",
    }
}
