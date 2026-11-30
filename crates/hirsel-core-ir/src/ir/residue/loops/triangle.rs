//! One reservation for a loop whose child runs the outer counter's own value
//! each trip. With the counter rising by one from `r0` until it equals `n`,
//! trip `j` costs `child * j` steps and then `latch` steps on its back edge.
//! Entry reserves that sum for `r0 <= j < n`. An exit taken inside trip `r`
//! has run the child but not the latch, and refunds every later trip.
use super::*;

/// Counters and step weights stay at or below 2^16. Every product below is
/// then exact, and a count the slice could never grant cannot wrap into one
/// it would.
const CAP: u64 = 1 << 16;

pub(super) struct Triangle {
    header: usize,
    pub(super) child: usize,
    pub(super) back: EdgeId,
    /// Body blocks in control order, the child's header and path included.
    path: Vec<usize>,
    inner: BTreeSet<usize>,
    counter: AddressId,
    index: ValueId,
    done: ValueId,
    limit: ValueId,
    child_index: ValueId,
    child_limit: ValueId,
    child_steps: u64,
    latch_steps: u64,
}

enum To {
    Block(usize),
    Extra(usize),
    Next,
}
enum Link {
    Jump(To),
    Branch(ValueId, To, To),
}

fn target(b: &Body, e: EdgeId) -> usize {
    b.edges[e.index()].target.index()
}

fn constant(rows: &mut Vec<Row>, fresh: &mut Fresh, bits: u64) -> ValueId {
    let result = fresh.value(WORD);
    rows.push((Inst::Const { result, bits }, None));
    result
}

fn wrapping(
    rows: &mut Vec<Row>,
    fresh: &mut Fresh,
    op: ArithOp,
    left: ValueId,
    right: ValueId,
) -> ValueId {
    let result = fresh.value(WORD);
    rows.push((
        Inst::IntArith {
            result,
            flag: None,
            op,
            mode: ArithMode::Wrapping,
            left,
            right,
        },
        None,
    ));
    result
}

/// Half of `left - right`. Flagged division cannot raise, and two never sets the flag.
fn half(rows: &mut Vec<Row>, fresh: &mut Fresh, left: ValueId, right: ValueId) -> ValueId {
    let twice = wrapping(rows, fresh, ArithOp::Sub, left, right);
    let two = constant(rows, fresh, 2);
    let result = fresh.value(WORD);
    let flag = fresh.value(BOOL);
    rows.push((
        Inst::IntArith {
            result,
            flag: Some(flag),
            op: ArithOp::Div,
            mode: ArithMode::Checked,
            left: twice,
            right: two,
        },
        None,
    ));
    result
}

impl Triangle {
    pub(super) fn find(
        b: &Body,
        header: usize,
        constants: &[Option<u64>],
        locals: &[Option<SlotId>],
        membership: &[Vec<usize>],
        catalog: &BTreeMap<usize, Counted>,
    ) -> Option<Self> {
        let block = &b.blocks[header];
        let [
            Inst::Read {
                result: index,
                address: counter,
                mode: ReadMode::Bits,
            },
            Inst::Compare {
                result: done,
                op: CompareOp::Eq,
                left,
                right: limit,
            },
        ] = block.insts.get(&b.insts)?
        else {
            return None;
        };
        let Terminator::Branch { condition, yes, no } = b.terminators[header] else {
            return None;
        };
        let inside = |i: usize| i != header && membership[i].contains(&header);
        let plain = |e: EdgeId| b.edges[e.index()].args.len == 0;
        if left != index
            || condition != *done
            || block.params.len != 0
            || b.values[index.index()] != WORD
            || locals[counter.index()].is_none()
            || inside(target(b, yes))
            || target(b, yes) == header
            || !plain(no)
        {
            return None;
        }
        let mut path = Vec::new();
        let mut child = None;
        let mut previous = header;
        let mut at = target(b, no);
        let back = loop {
            if !inside(at) || path.contains(&at) || b.blocks[at].params.len != 0 {
                return None;
            }
            path.push(at);
            if child.is_none()
                && let Some(q) = catalog.get(&at)
            {
                // The child counts from zero in its own local, one at a time,
                // and leaves only through its header.
                let own = q.slot?;
                let rows = b.blocks[previous].insts.get(&b.insts)?;
                let first = rows.iter().rev().find_map(|i| match *i {
                    Inst::Store { address, value }
                        if locals[address.index()] == locals[own.index()] =>
                    {
                        Some(value)
                    }
                    _ => None,
                })?;
                let Terminator::Branch { no: after, .. } = b.terminators[at] else {
                    return None;
                };
                if q.early.is_some()
                    || !q.inner.is_empty()
                    || q.stride != 1
                    || q.steps > CAP
                    || constants[first.index()] != Some(0)
                    || !plain(after)
                    || q.path.iter().any(|i| path.contains(i))
                {
                    return None;
                }
                path.extend(&q.path);
                child = Some(q);
                previous = at;
                at = target(b, after);
                continue;
            }
            let next = match b.terminators[at] {
                Terminator::Jump(e) if target(b, e) == header => break e,
                Terminator::Jump(e) => e,
                // Trip r has run the child by now, so leaving here spends r child trips.
                Terminator::Branch { yes, no, .. } if child.is_some() => {
                    let (stay, leave) = if inside(target(b, yes)) {
                        (yes, no)
                    } else {
                        (no, yes)
                    };
                    if inside(target(b, leave)) || target(b, leave) == header || !plain(leave) {
                        return None;
                    }
                    stay
                }
                _ => return None,
            };
            if !plain(next) {
                return None;
            }
            previous = at;
            at = target(b, next);
        };
        let q = child?;
        let latch = *path.last()?;
        let inner: BTreeSet<usize> = q.path.iter().copied().chain([q.header]).collect();
        let steps = |i: usize| {
            let rows = b.blocks[i].insts.get(&b.insts).unwrap();
            rows.iter()
                .filter(|i| matches!(i, Inst::Step { .. }))
                .count() as u64
        };
        let members = membership.iter().filter(|m| m.contains(&header)).count();
        if members != path.len() + 1
            || inner.contains(&latch)
            || steps(latch) > CAP
            || path
                .iter()
                .any(|i| *i != latch && !inner.contains(i) && steps(*i) != 0)
        {
            return None;
        }
        Some(Self {
            header,
            child: q.header,
            back,
            inner,
            counter: *counter,
            index: *index,
            done: *done,
            limit: *limit,
            child_index: q.index,
            child_limit: q.limit,
            child_steps: q.steps,
            latch_steps: steps(latch),
            path,
        })
    }

    pub(super) fn blocks(&self) -> BTreeSet<usize> {
        self.path.iter().copied().chain([self.header]).collect()
    }

    /// `k * (child * k + bias)`: twice the steps of `k` whole trips when the
    /// bias is `2 * latch - child`.
    fn doubled(&self, rows: &mut Vec<Row>, fresh: &mut Fresh, k: ValueId, bias: u64) -> ValueId {
        let scaled = if self.child_steps == 1 {
            k
        } else {
            let weight = constant(rows, fresh, self.child_steps);
            wrapping(rows, fresh, ArithOp::Mul, k, weight)
        };
        let bias = constant(rows, fresh, bias);
        let factor = wrapping(rows, fresh, ArithOp::Add, scaled, bias);
        wrapping(rows, fresh, ArithOp::Mul, k, factor)
    }

    /// Leaving inside trip `index` has spent its child but not its latch:
    /// `2 * refund = total - index * (child * index + child + 2 * latch)`.
    fn refund(
        &self,
        fresh: &mut Fresh,
        index: ValueId,
        total: ValueId,
        call: CallId,
    ) -> (Vec<Row>, ValueId) {
        let mut rows = Vec::new();
        let bias = 2 * self.latch_steps + self.child_steps;
        let spent = self.doubled(&mut rows, fresh, index, bias);
        let amount = half(&mut rows, fresh, total, spent);
        rows.push((Inst::Call { call }, None));
        (rows, amount)
    }

    pub(super) fn derive(
        &self,
        m: &Module,
        b: &Body,
        constants: &[Option<u64>],
        locals: &[Option<SlotId>],
        p: &Placement,
    ) -> Option<Version> {
        let mut fresh = Fresh {
            first: p.first_value,
            types: Vec::new(),
            rename: BTreeMap::new(),
        };
        let slot = locals[self.counter.index()];
        let latch = *self.path.last()?;
        let mut guard = Vec::new();
        let start = fresh.value(WORD);
        guard.push((
            Inst::Read {
                result: start,
                address: self.counter,
                mode: ReadMode::Bits,
            },
            None,
        ));
        let whole = (2 * self.latch_steps).wrapping_sub(self.child_steps);
        let total = self.doubled(&mut guard, &mut fresh, self.limit, whole);
        let begun = self.doubled(&mut guard, &mut fresh, start, whole);
        let count = half(&mut guard, &mut fresh, total, begun);

        let header = b.blocks[self.header].insts.start as usize;
        let index = fresh.define(b, self.index);
        let done = fresh.define(b, self.done);
        let head = vec![
            (
                Inst::Read {
                    result: index,
                    address: self.counter,
                    mode: ReadMode::Bits,
                },
                b.inst_anchors[header],
            ),
            (
                Inst::Compare {
                    result: done,
                    op: CompareOp::Eq,
                    left: index,
                    right: self.limit,
                },
                b.inst_anchors[header + 1],
            ),
        ];

        let bounds = wf::places::inline_bounds(m, b);
        let defined: BTreeSet<AddressId> = self
            .path
            .iter()
            .flat_map(|&i| b.blocks[i].insts.get(&b.insts).unwrap())
            .filter_map(|i| match i {
                Inst::Address { address, .. } => Some(*address),
                _ => None,
            })
            .collect();
        // Each value known to be the outer counter (false) or the child's
        // counter (true) plus a constant.
        let mut offsets =
            BTreeMap::from([(self.index, (false, 0u64)), (self.child_index, (true, 0))]);
        let mut most = CAP;
        let mut addresses = Vec::new();
        let mut remap = BTreeMap::new();
        let mut plans = Vec::<(Vec<Row>, Option<Anchor>, Link)>::new();
        let mut starts = BTreeMap::new();
        let mut extras = Vec::<(Vec<Row>, Option<usize>)>::new();
        let mut amounts = Vec::new();
        let mut after_child = false;
        let mut stored = false;
        for &block in &self.path {
            starts.insert(block, plans.len());
            let source = &b.blocks[block];
            let in_child = self.inner.contains(&block);
            let mut rows = Vec::new();
            let mut stepped = false;
            for at in source.insts.start..source.insts.start + source.insts.len {
                let row = &b.insts[at as usize];
                let site = b.inst_anchors[at as usize];
                let addr = |a: AddressId| {
                    if defined.contains(&a) {
                        remap.get(&a).copied()
                    } else {
                        Some(a)
                    }
                };
                // Inside the loop the counter is below n, and inside the child
                // its counter is below the outer one, so neither sum can wrap.
                let sum = match *row {
                    Inst::Binary {
                        result,
                        op: BinaryOp::Add,
                        left,
                        right,
                        fail: None,
                    }
                    | Inst::IntArith {
                        result,
                        flag: None,
                        op: ArithOp::Add,
                        mode: ArithMode::Wrapping,
                        left,
                        right,
                    } => [(left, right), (right, left)]
                        .into_iter()
                        .find_map(|(v, k)| {
                            let &(inner, d) = offsets.get(&v)?;
                            let d = d.checked_add(constants[k.index()]?)?;
                            (d <= CAP && (!inner || in_child)).then_some((inner, d))
                        })
                        .map(|known| (result, left, right, known)),
                    _ => None,
                };
                if let Some((result, left, right, known)) = sum {
                    let (left, right) = (fresh.get(left), fresh.get(right));
                    offsets.insert(result, known);
                    rows.push((
                        Inst::IntArith {
                            result: fresh.define(b, result),
                            flag: None,
                            op: ArithOp::Add,
                            mode: ArithMode::Wrapping,
                            left,
                            right,
                        },
                        site,
                    ));
                    continue;
                }
                let inst = match *row {
                    Inst::Step { .. } => {
                        stepped = true;
                        continue;
                    }
                    Inst::StorageLive { .. } | Inst::StorageDead { .. } => row.clone(),
                    Inst::IntArith {
                        result,
                        flag: Some(flag),
                        op,
                        mode,
                        left,
                        right,
                    } => {
                        let (left, right) = (fresh.get(left), fresh.get(right));
                        Inst::IntArith {
                            result: fresh.define(b, result),
                            flag: Some(fresh.define(b, flag)),
                            op,
                            mode,
                            left,
                            right,
                        }
                    }
                    Inst::Binary {
                        result,
                        op,
                        left,
                        right,
                        fail: None,
                    } if row.can_fail(b) => {
                        // The flagged form decides. On failure the refund runs
                        // first and the original row then raises at its own site.
                        let flagged = match op {
                            BinaryOp::Add => ArithOp::Add,
                            BinaryOp::Sub => ArithOp::Sub,
                            BinaryOp::Mul => ArithOp::Mul,
                            _ => return None,
                        };
                        if !after_child || in_child || stepped {
                            return None;
                        }
                        let (left, right) = (fresh.get(left), fresh.get(right));
                        let overflow = fresh.value(BOOL);
                        rows.push((
                            Inst::IntArith {
                                result: fresh.define(b, result),
                                flag: Some(overflow),
                                op: flagged,
                                mode: ArithMode::Checked,
                                left,
                                right,
                            },
                            site,
                        ));
                        let call = CallId(p.call.0 + 1 + extras.len() as u32);
                        let (mut out, amount) = self.refund(&mut fresh, index, total, call);
                        out.push((
                            Inst::Binary {
                                result: fresh.value(b.values[result.index()]),
                                op,
                                left,
                                right,
                                fail: None,
                            },
                            site,
                        ));
                        amounts.push(amount);
                        extras.push((out, None));
                        let fails = To::Extra(extras.len() - 1);
                        let piece = std::mem::take(&mut rows);
                        plans.push((piece, None, Link::Branch(overflow, fails, To::Next)));
                        continue;
                    }
                    Inst::Read {
                        result,
                        address,
                        mode: ReadMode::Bits,
                    } if locals[address.index()] == slot => {
                        if stored {
                            return None;
                        }
                        offsets.insert(result, (false, 0));
                        Inst::Read {
                            result: fresh.define(b, result),
                            address: addr(address)?,
                            mode: ReadMode::Bits,
                        }
                    }
                    Inst::Store { address, value } if locals[address.index()] == slot => {
                        if stored || block != latch || offsets.get(&value) != Some(&(false, 1)) {
                            return None;
                        }
                        stored = true;
                        Inst::Store {
                            address: addr(address)?,
                            value: fresh.get(value),
                        }
                    }
                    Inst::Address { address, .. } => {
                        let info = &b.addresses[address.index()];
                        let base = match info.base {
                            AddressBase::Value(v) => AddressBase::Value(fresh.get(v)),
                            AddressBase::Address(a) => AddressBase::Address(addr(a)?),
                            other => other,
                        };
                        let mut steps = info.steps.get(&b.pools.steps)?.to_vec();
                        let end = steps.len();
                        for (j, step) in steps.iter_mut().enumerate() {
                            *step = match *step {
                                Step::Element(v) => {
                                    let bound = bounds[address.index()].last()?;
                                    if j + 1 != end
                                        || info.ty != PlaceTy::Value(Ty::Scalar(bound.scalar?))
                                    {
                                        return None;
                                    }
                                    // The outer counter is at most n - 1 and the
                                    // child's at most n - 2.
                                    let room = match (offsets.get(&v), constants[v.index()]) {
                                        (Some(&(inner, d)), _) if !inner || in_child => bound
                                            .length
                                            .checked_add(u64::from(inner))?
                                            .checked_sub(d)?,
                                        (None, Some(k)) if k < bound.length => CAP,
                                        _ => return None,
                                    };
                                    most = most.min(room);
                                    Step::Index(fresh.get(v))
                                }
                                Step::Index(v) => Step::Index(fresh.get(v)),
                                Step::Byte(v) => Step::Byte(fresh.get(v)),
                                other => other,
                            };
                        }
                        let a = AddressId(p.first_address + addresses.len() as u32);
                        if remap.insert(address, a).is_some() {
                            return None;
                        }
                        addresses.push((base, steps, info.ty));
                        Inst::Address {
                            address: a,
                            fail: None,
                        }
                    }
                    _ => renamed(b, row, &mut fresh, addr)?,
                };
                rows.push((inst, site));
            }
            let link = match b.terminators[block] {
                Terminator::Branch { condition, yes, no } if block == self.child => {
                    if offsets.get(&self.child_limit) != Some(&(false, 0)) {
                        return None;
                    }
                    after_child = true;
                    Link::Branch(
                        fresh.get(condition),
                        To::Block(target(b, yes)),
                        To::Block(target(b, no)),
                    )
                }
                Terminator::Jump(e) => Link::Jump(To::Block(target(b, e))),
                Terminator::Branch { condition, yes, no } if !in_child => {
                    let leaves = !self.path.contains(&target(b, yes));
                    let (stay, leave) = if leaves { (no, yes) } else { (yes, no) };
                    let call = CallId(p.call.0 + 1 + extras.len() as u32);
                    let (out, amount) = self.refund(&mut fresh, index, total, call);
                    amounts.push(amount);
                    extras.push((out, Some(target(b, leave))));
                    let exit = To::Extra(extras.len() - 1);
                    let more = To::Block(target(b, stay));
                    let (yes, no) = if leaves { (exit, more) } else { (more, exit) };
                    Link::Branch(fresh.get(condition), yes, no)
                }
                _ => return None,
            };
            plans.push((rows, source.anchor, link));
        }
        if !stored || fresh.rename.contains_key(&self.limit) {
            return None;
        }

        let ordered = fresh.value(BOOL);
        guard.push((
            Inst::Compare {
                result: ordered,
                op: CompareOp::Le,
                left: start,
                right: self.limit,
            },
            None,
        ));
        let eligible = if let Some(n) = constants[self.limit.index()] {
            if n > most {
                return None;
            }
            ordered
        } else {
            let top = constant(&mut guard, &mut fresh, most);
            let fits = fresh.value(BOOL);
            guard.push((
                Inst::Compare {
                    result: fits,
                    op: CompareOp::Le,
                    left: self.limit,
                    right: top,
                },
                None,
            ));
            let both = fresh.value(BOOL);
            guard.push((
                Inst::Binary {
                    result: both,
                    op: BinaryOp::BitAnd,
                    left: ordered,
                    right: fits,
                    fail: None,
                },
                None,
            ));
            both
        };
        guard.push((Inst::Call { call: p.call }, None));
        let granted = fresh.value(BOOL);

        let fast = p.guard + 1;
        let body = fast + 1;
        let extra = body + plans.len();
        let to = |t: To, at: usize| {
            Some(EdgeTo::new(
                match t {
                    To::Block(h) if h == self.header => fast,
                    To::Block(h) => body + *starts.get(&h)?,
                    To::Extra(k) => extra + k,
                    To::Next => body + at + 1,
                },
                vec![],
            ))
        };
        // The checked header runs once more on the way out through `done`:
        // it reads the same counter and leaves by its own exit edge.
        let mut blocks = vec![
            BlockPlan {
                params: vec![],
                rows: guard,
                end: End::Branch(
                    granted,
                    EdgeTo::new(fast, vec![]),
                    EdgeTo::new(self.header, vec![]),
                ),
                anchor: None,
            },
            BlockPlan {
                params: vec![],
                rows: head,
                end: End::Branch(
                    done,
                    EdgeTo::new(self.header, vec![]),
                    EdgeTo::new(body, vec![]),
                ),
                anchor: b.blocks[self.header].anchor,
            },
        ];
        for (at, (rows, anchor, link)) in plans.into_iter().enumerate() {
            let end = match link {
                Link::Jump(next) => End::Jump(to(next, at)?),
                Link::Branch(condition, yes, no) => {
                    End::Branch(condition, to(yes, at)?, to(no, at)?)
                }
            };
            blocks.push(BlockPlan {
                params: vec![],
                rows,
                end,
                anchor,
            });
        }
        let refunds = (extra - p.guard..).zip(amounts).collect();
        for (rows, leave) in extras {
            blocks.push(BlockPlan {
                params: vec![],
                rows,
                end: match leave {
                    Some(outside) => End::Jump(EdgeTo::new(outside, vec![])),
                    None => End::Unreachable,
                },
                anchor: None,
            });
        }
        Some(Version {
            values: fresh.types,
            addresses,
            blocks,
            refunds,
            count,
            eligible,
            granted,
        })
    }
}
