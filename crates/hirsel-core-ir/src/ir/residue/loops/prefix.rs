//! Fuse the COPY for a fixed scalar fill with a counted loop immediately
//! following it. One `StepRoom` before the fill asks for both. With room the
//! COPY is a paid debit and the same answer selects the paid loop; without
//! it the checked COPY runs. Both paths execute the same fill and counter setup.
use super::*;
use hirsel_core_ids::work_steps::table::COPY;

struct Fill {
    pre: usize,
    bytes: u64,
    /// The COPY charge of the fill.
    copy: u64,
    /// The COPY charge and every step of the loop.
    steps: u64,
}

pub(super) struct Admission {
    pre: usize,
    at: usize,
    copy: u64,
    total: u64,
}

fn predecessors(b: &Body, target: usize) -> Vec<usize> {
    let mut incoming = Vec::new();
    for i in 0..b.blocks.len() {
        for_each_successor(b, i, |next| {
            if next.index() == target {
                incoming.push(i);
            }
        });
    }
    incoming
}

fn only(b: &Body, target: usize) -> Option<usize> {
    let incoming = predecessors(b, target);
    let [pred] = incoming.as_slice() else {
        return None;
    };
    Some(*pred)
}

fn destination(b: &Body, e: EdgeId) -> usize {
    b.edges[e.index()].target.index()
}

fn jump(b: &Body, i: usize, to: usize) -> bool {
    matches!(b.terminators[i], Terminator::Jump(e) if destination(b, e) == to)
}

impl Fill {
    fn before(
        m: &Module,
        b: &Body,
        q: &Counted,
        setup: usize,
        constants: &[Option<u64>],
        v: &Version,
    ) -> Option<Self> {
        // The ordinary version must have discharged all its range predicates.
        if v.granted != v.room || q.early.is_some() {
            return None;
        }
        let rows = b.blocks[setup].insts.get(&b.insts)?;
        let Inst::Store { address, value } = *rows.last()? else {
            return None;
        };
        if Some(address) != q.slot
            || rows.iter().any(|i| {
                i.can_fail(b)
                    || !matches!(
                        i,
                        Inst::Const { .. }
                            | Inst::Pointer { .. }
                            | Inst::StorageLive { .. }
                            | Inst::Address { .. }
                            | Inst::LayoutConst { .. }
                            | Inst::Copy { .. }
                            | Inst::Store { .. }
                    )
            })
        {
            return None;
        }
        let trips = constants[q.limit.index()]?
            .saturating_sub(constants[value.index()]?)
            .div_ceil(q.stride);
        let loop_steps = trips.checked_mul(q.steps)?;
        let head = only(b, setup)?;
        let Terminator::Branch { yes, no, .. } = b.terminators[head] else {
            return None;
        };
        let latch = destination(b, yes);
        if destination(b, no) != setup || !jump(b, latch, head) {
            return None;
        }
        let pre = predecessors(b, head).into_iter().find(|&p| p != latch)?;
        let (proved_latch, bytes) = wf::metering::fixed_fill(m, b, pre)?;
        if proved_latch != latch
            || bytes == 0
            || b.blocks[latch]
                .insts
                .get(&b.insts)?
                .iter()
                .any(|i| i.can_fail(b))
        {
            return None;
        }
        let copy = COPY.steps(bytes);
        Some(Self {
            pre,
            bytes,
            copy,
            steps: loop_steps.checked_add(copy)?,
        })
    }

    fn charged(&self, b: &Body, row: &Inst, constants: &[Option<u64>]) -> bool {
        let Inst::Call { call } = row else {
            return false;
        };
        let call = &b.calls[call.index()];
        let Some([Arg::Value(bytes), Arg::Value(shift), Arg::Value(weight)]) =
            call.args.get(&b.pools.args)
        else {
            return false;
        };
        call.callee == Callee::Runtime(RtOp::WorkSteps)
            && constants[bytes.index()] == Some(self.bytes)
            && constants[shift.index()] == Some(u64::from(COPY.shift))
            && constants[weight.index()] == Some(COPY.weight)
    }
}

impl Admission {
    pub(super) fn find(
        m: &Module,
        b: &Body,
        q: &Counted,
        entry: usize,
        constants: &[Option<u64>],
        v: &Version,
    ) -> Option<Self> {
        let setup = b
            .terminators
            .iter()
            .position(|t| matches!(t, Terminator::Jump(e) if e.index() == entry))?;
        let fill = Fill::before(m, b, q, setup, constants, v)?;
        let rows = b.blocks[fill.pre].insts.get(&b.insts)?;
        let at = rows
            .iter()
            .rposition(|i| !matches!(i, Inst::Const { .. }))?;
        fill.charged(b, &rows[at], constants).then_some(Self {
            pre: fill.pre,
            at,
            copy: fill.copy,
            total: fill.steps,
        })
    }

    pub(super) fn emit(self, m: &mut Module, b: &mut Body, p: &Placement, granted: ValueId) {
        let admission = b.blocks.len();
        let slow = admission + 1;
        let join = admission + 2;
        let paid = admission + 3;
        let count = ValueId(b.values.len() as u32);
        let copy = ValueId(count.0 + 1);
        b.values.extend([WORD, WORD]);
        b.calls[p.call.index()].args = PoolRange::push(&mut b.pools.args, [Arg::Value(count)]);
        let debit = CallId(b.calls.len() as u32);
        add_call(m, b, RtOp::StepPaid, &[copy], &[]);
        let original = b.blocks[self.pre].insts;
        let at = original.start as usize + self.at;
        let tail = (at..(original.start + original.len) as usize)
            .map(|i| (b.insts[i].clone(), b.inst_anchors[i]))
            .collect::<Vec<_>>();
        let original_end = b.terminators[self.pre].clone();
        let anchor = b.blocks[self.pre].anchor;
        b.blocks[self.pre].insts.len = self.at as u32;
        b.terminators[self.pre] = Terminator::Jump(EdgeTo::new(admission, vec![]).emit(b, false));
        BlockPlan {
            params: vec![],
            rows: vec![
                (
                    Inst::Const {
                        result: count,
                        bits: self.total,
                    },
                    None,
                ),
                (Inst::Call { call: p.call }, None),
            ],
            end: End::Branch(
                granted,
                EdgeTo::new(paid, vec![]),
                EdgeTo::new(slow, vec![]),
            ),
            anchor: None,
        }
        .emit(b);
        BlockPlan {
            params: vec![],
            rows: tail[..1].to_vec(),
            end: End::Jump(EdgeTo::new(join, vec![])),
            anchor,
        }
        .emit(b);
        let tail_start = b.insts.len() as u32;
        for (row, site) in tail.into_iter().skip(1) {
            b.insts.push(row);
            b.inst_anchors.push(site);
        }
        b.blocks.push(Block {
            params: PoolRange::new(0, 0),
            insts: PoolRange::new(tail_start, b.insts.len() as u32 - tail_start),
            anchor,
            decision: false,
        });
        b.terminators.push(original_end);
        BlockPlan {
            params: vec![],
            rows: vec![
                (
                    Inst::Const {
                        result: copy,
                        bits: self.copy,
                    },
                    None,
                ),
                (Inst::Call { call: debit }, None),
            ],
            end: End::Jump(EdgeTo::new(join, vec![])),
            anchor,
        }
        .emit(b);
        let old = std::mem::take(&mut b.insts);
        let sites = std::mem::take(&mut b.inst_anchors);
        for block in &mut b.blocks {
            let rows = block.insts;
            block.insts.start = b.insts.len() as u32;
            b.insts.extend_from_slice(rows.get(&old).unwrap());
            b.inst_anchors
                .extend_from_slice(&sites[rows.start as usize..(rows.start + rows.len) as usize]);
        }
    }
}

/// The fill's paid COPY debit, once the admission at `admission` is the
/// one this planner would emit for the loop guarded at `g`.
pub(super) fn verify(
    m: &Module,
    b: &Body,
    q: &Counted,
    g: usize,
    admission: usize,
    call: CallId,
    v: &Version,
    constants: &[Option<u64>],
) -> Option<CallId> {
    let setup = only(b, g)?;
    if !jump(b, setup, g) {
        return None;
    }
    let fill = Fill::before(m, b, q, setup, constants, v)?;
    let Terminator::Branch { condition, yes, no } = b.terminators[admission] else {
        return None;
    };
    let slow = destination(b, no);
    let paid = destination(b, yes);
    let join = fill.pre;
    let [work] = b.blocks[slow].insts.get(&b.insts)? else {
        return None;
    };
    let [
        Inst::Const {
            result: copy,
            bits: charge,
        },
        Inst::Call { call: debit },
    ] = b.blocks[paid].insts.get(&b.insts)?
    else {
        return None;
    };
    let site = &b.calls[debit.index()];
    if condition != v.granted
        || [admission, join, slow].contains(&paid)
        || [admission, join].contains(&slow)
        || only(b, slow)? != admission
        || only(b, paid)? != admission
        || !jump(b, slow, join)
        || !jump(b, paid, join)
        || predecessors(b, join) != [slow.min(paid), slow.max(paid)]
        || !fill.charged(b, work, constants)
        || *charge != fill.copy
        || site.callee != Callee::Runtime(RtOp::StepPaid)
        || site.args.get(&b.pools.args)? != [Arg::Value(*copy)]
        || !b.blocks[join]
            .insts
            .get(&b.insts)?
            .iter()
            .all(|i| matches!(i, Inst::Const { .. }))
    {
        return None;
    }
    let [
        Inst::Const {
            result: count,
            bits,
        },
        Inst::Call { call: owner },
    ] = b.blocks[admission].insts.get(&b.insts)?
    else {
        return None;
    };
    (call == *owner
        && fill.steps == *bits
        && b.calls[call.index()].args.get(&b.pools.args)? == [Arg::Value(*count)])
    .then_some(*debit)
}
