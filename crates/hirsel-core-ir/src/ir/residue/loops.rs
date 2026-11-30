//! A guarded loop has a reserve block, a fast header and a fast latch.
//! The original header and latch still handle a short window or a range miss.
use super::*;
use hirsel_core_layout::Scalar;

const WORD: Ty = Ty::Scalar(Scalar::U64);
const BOOL: Ty = Ty::Scalar(Scalar::Bool);

mod counted;
mod verify;
use counted::Counted;
pub(crate) use verify::verify;

#[derive(PartialEq, Eq)]
struct EdgeTo {
    target: BlockId,
    args: Vec<ValueId>,
}
impl EdgeTo {
    fn new(target: usize, args: Vec<ValueId>) -> Self {
        Self {
            target: BlockId(target as u32),
            args,
        }
    }
    fn matches(&self, b: &Body, id: EdgeId) -> bool {
        let edge = &b.edges[id.index()];
        self.target == edge.target && Some(&self.args[..]) == edge.args.get(&b.pools.values)
    }
    fn emit(self, b: &mut Body, cold: bool) -> EdgeId {
        let id = EdgeId(b.edges.len() as u32);
        b.edges.push(Edge {
            target: self.target,
            args: PoolRange::push(&mut b.pools.values, self.args),
            cold,
        });
        id
    }
}

enum End {
    Jump(EdgeTo),
    Branch(ValueId, EdgeTo, EdgeTo),
}
struct BlockPlan {
    params: Vec<ValueId>,
    rows: Vec<(Inst, Option<Anchor>)>,
    end: End,
    anchor: Option<Anchor>,
}
impl BlockPlan {
    fn emit(self, b: &mut Body) {
        let params = PoolRange::push(&mut b.pools.values, self.params);
        let start = b.insts.len() as u32;
        for (inst, anchor) in self.rows {
            b.insts.push(inst);
            b.inst_anchors.push(anchor);
        }
        let insts = PoolRange::new(start, b.insts.len() as u32 - start);
        b.blocks.push(Block {
            params,
            insts,
            anchor: self.anchor,
            decision: false,
        });
        let term = match self.end {
            End::Jump(edge) => Terminator::Jump(edge.emit(b, false)),
            End::Branch(condition, yes, no) => Terminator::Branch {
                condition,
                yes: yes.emit(b, false),
                no: no.emit(b, false),
            },
        };
        b.terminators.push(term);
    }
    fn matches(&self, b: &Body, id: usize) -> bool {
        let block = &b.blocks[id];
        if Some(self.params.as_slice()) != block.params.get(&b.pools.values)
            || block.insts.len as usize != self.rows.len()
            || block.anchor != self.anchor
        {
            return false;
        }
        for (i, (inst, anchor)) in self.rows.iter().enumerate() {
            let i = block.insts.start as usize + i;
            if b.insts[i] != *inst || b.inst_anchors[i] != *anchor {
                return false;
            }
        }
        match (&self.end, &b.terminators[id]) {
            (End::Jump(edge), Terminator::Jump(e)) => edge.matches(b, *e),
            (End::Branch(c, y, n), Terminator::Branch { condition, yes, no }) => {
                c == condition && y.matches(b, *yes) && n.matches(b, *no)
            }
            _ => false,
        }
    }
}

struct Fresh {
    first: u32,
    types: Vec<Ty>,
    rename: BTreeMap<ValueId, ValueId>,
}
impl Fresh {
    fn value(&mut self, ty: Ty) -> ValueId {
        let v = ValueId(self.first + self.types.len() as u32);
        self.types.push(ty);
        v
    }
    fn define(&mut self, b: &Body, src: ValueId) -> ValueId {
        let dst = self.value(b.values[src.index()]);
        self.rename.insert(src, dst);
        dst
    }
    fn get(&self, v: ValueId) -> ValueId {
        self.rename.get(&v).copied().unwrap_or(v)
    }
}

struct Version {
    values: Vec<Ty>,
    addresses: Vec<(AddressBase, Vec<Step>, PlaceTy)>,
    blocks: Vec<BlockPlan>,
    refund: Option<ValueId>,
    count: ValueId,
    eligible: ValueId,
    granted: ValueId,
}

struct Placement {
    guard: usize,
    first_value: u32,
    first_address: u32,
    call: CallId,
}

// Rounding delta/stride upward as quotient + min(remainder, 1) also
// handles MAX without overflowing the numerator.
fn trip_count(
    rows: &mut Vec<(Inst, Option<Anchor>)>,
    fresh: &mut Fresh,
    delta: ValueId,
    stride: u64,
) -> ValueId {
    if stride == 1 {
        return delta;
    }
    let divisor = fresh.value(WORD);
    let one = fresh.value(WORD);
    rows.push((
        Inst::Const {
            result: divisor,
            bits: stride,
        },
        None,
    ));
    rows.push((
        Inst::Const {
            result: one,
            bits: 1,
        },
        None,
    ));
    let mut binary = |op, left, right| {
        let result = fresh.value(WORD);
        rows.push((
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail: None,
            },
            None,
        ));
        result
    };
    let full = binary(BinaryOp::Div, delta, divisor);
    let tail = binary(BinaryOp::Rem, delta, divisor);
    let partial = binary(BinaryOp::Min, tail, one);
    let trips = fresh.value(WORD);
    rows.push((
        Inst::IntArith {
            result: trips,
            flag: None,
            op: ArithOp::Add,
            mode: ArithMode::Wrapping,
            left: full,
            right: partial,
        },
        None,
    ));
    trips
}

impl Version {
    fn derive(
        m: &Module,
        b: &Body,
        q: &Counted,
        start_args: &[ValueId],
        constants: &[Option<u64>],
        p: &Placement,
    ) -> Option<Self> {
        let params = b.blocks[q.header].params.get(&b.pools.values)?;
        let mut fresh = Fresh {
            first: p.first_value,
            types: Vec::new(),
            rename: BTreeMap::new(),
        };
        let mut guard = Vec::new();
        let start = if let Some(address) = q.slot {
            let start = fresh.value(WORD);
            guard.push((
                Inst::Read {
                    result: start,
                    address,
                    mode: ReadMode::Bits,
                },
                None,
            ));
            start
        } else {
            start_args[params.iter().position(|v| *v == q.index)?]
        };
        let trips = fresh.value(WORD);
        guard.push((
            Inst::IntArith {
                result: trips,
                flag: None,
                op: ArithOp::Sub,
                mode: ArithMode::Saturating,
                left: q.limit,
                right: start,
            },
            None,
        ));
        let trips = trip_count(&mut guard, &mut fresh, trips, q.stride);
        let count = if q.steps == 1 {
            trips
        } else {
            let cost = fresh.value(WORD);
            guard.push((
                Inst::Const {
                    result: cost,
                    bits: q.steps,
                },
                None,
            ));
            let count = fresh.value(WORD);
            guard.push((
                Inst::IntArith {
                    result: count,
                    flag: None,
                    op: ArithOp::Mul,
                    mode: ArithMode::Saturating,
                    left: trips,
                    right: cost,
                },
                None,
            ));
            count
        };
        let granted = fresh.value(BOOL);
        let fast_params: Vec<_> = params.iter().map(|&v| fresh.define(b, v)).collect();
        let Terminator::Branch { condition, .. } = b.terminators[q.header] else {
            return None;
        };
        let more = fresh.define(b, condition);
        let mut head = Vec::new();
        let header = b.blocks[q.header].insts;
        if let Some(address) = q.slot {
            let result = fresh.define(b, q.index);
            head.push((
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits,
                },
                b.inst_anchors[header.start as usize],
            ));
        }
        let head_test = Inst::Compare {
            result: more,
            op: CompareOp::Lt,
            left: fresh.get(q.index),
            right: q.limit,
        };
        head.push((
            head_test,
            b.inst_anchors[(header.start + header.len - 1) as usize],
        ));
        let mut latch = Vec::new();
        let mut pieces = Vec::new();
        let mut addresses = Vec::new();
        let mut remap = BTreeMap::new();
        let mut limits = BTreeMap::<ValueId, u64>::new();
        if q.stride > 1 {
            limits.insert(q.limit, u64::MAX - (q.stride - 1));
        }
        let mut predicates = Vec::new();
        let mut offsets = BTreeMap::from([(q.index, (q.header, q.limit, 0u64))]);
        let membership = (!q.inner.is_empty()).then(|| headers(b));
        for (&header, &(index, limit)) in &q.inner {
            offsets.insert(index, (header, limit, 0));
        }
        let bounds = std::cell::OnceCell::new();
        let rows = || {
            q.path.iter().flat_map(|&i| {
                let r = b.blocks[i].insts;
                r.start..r.start + r.len
            })
        };
        let updated_addresses: BTreeSet<_> = rows()
            .map(|i| &b.insts[i as usize])
            .filter_map(|i| match i {
                Inst::Address { address, .. } => Some(*address),
                _ => None,
            })
            .collect();
        for &block in &q.path {
            let source = &b.blocks[block];
            let params = source
                .params
                .get(&b.pools.values)?
                .iter()
                .map(|&v| fresh.define(b, v))
                .collect::<Vec<_>>();
            for at in source.insts.start..source.insts.start + source.insts.len {
                let row = &b.insts[at as usize];
                let affine_at = |v| {
                    let &(owner, limit, offset) = offsets.get(&v)?;
                    (owner == q.header || membership.as_ref()?.get(block)?.contains(&owner))
                        .then_some((owner, limit, offset))
                };
                let addr = |a: AddressId| {
                    if updated_addresses.contains(&a) {
                        remap.get(&a).copied()
                    } else {
                        Some(a)
                    }
                };
                // For i < limit, i + d fits in u64 exactly when limit - 1
                // fits below MAX - d. A zero-trip loop needs no proof.
                let affine = match *row {
                    Inst::Binary {
                        result,
                        op: BinaryOp::Add,
                        left,
                        right,
                        ..
                    }
                    | Inst::IntArith {
                        result,
                        op: ArithOp::Add,
                        mode: ArithMode::Wrapping,
                        left,
                        right,
                        ..
                    } => {
                        let offset =
                            [(left, right), (right, left)]
                                .into_iter()
                                .find_map(|(v, k)| {
                                    let (owner, limit, d) = affine_at(v)?;
                                    Some((owner, limit, d.checked_add(constants[k.index()]?)?))
                                });
                        if let Some((owner, limit, d)) = offset {
                            offsets.insert(result, (owner, limit, d));
                            if d > 1 {
                                let upper = u64::MAX - (d - 1);
                                limits
                                    .entry(limit)
                                    .and_modify(|n| *n = (*n).min(upper))
                                    .or_insert(upper);
                            }
                        }
                        offset.is_some()
                    }
                    _ => false,
                };
                if let Inst::Binary {
                    result,
                    op,
                    left,
                    right,
                    ..
                } = *row
                    && !fresh.rename.contains_key(&left)
                    && !fresh.rename.contains_key(&right)
                    && b.values[result.index()].int().is_some()
                    && let Some(op) = match op {
                        BinaryOp::Add => Some(ArithOp::Add),
                        BinaryOp::Sub => Some(ArithOp::Sub),
                        BinaryOp::Mul => Some(ArithOp::Mul),
                        _ => None,
                    }
                {
                    // The speculative form returns an overflow flag and cannot raise.
                    // A false guard runs the original operation at its original site.
                    let value = fresh.define(b, result);
                    let overflow = fresh.value(BOOL);
                    let fits = fresh.value(BOOL);
                    guard.push((
                        Inst::IntArith {
                            result: value,
                            flag: Some(overflow),
                            op,
                            mode: ArithMode::Checked,
                            left,
                            right,
                        },
                        None,
                    ));
                    guard.push((
                        Inst::Unary {
                            result: fits,
                            op: UnaryOp::Not,
                            operand: overflow,
                            fail: None,
                        },
                        None,
                    ));
                    predicates.push(fits);
                    continue;
                }
                let inst = match *row {
                    Inst::Step { .. } => continue,
                    Inst::LoopIteration | Inst::BuiltinUse { .. } => row.clone(),
                    Inst::Const { result, bits } => Inst::Const {
                        result: fresh.define(b, result),
                        bits,
                    },
                    Inst::IntArith {
                        result,
                        flag,
                        op,
                        mode,
                        left,
                        right,
                    } if mode != ArithMode::Checked => {
                        let (left, right) = (fresh.get(left), fresh.get(right));
                        Inst::IntArith {
                            result: fresh.define(b, result),
                            flag: flag.map(|v| fresh.define(b, v)),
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
                        ..
                    } if affine => Inst::IntArith {
                        left: fresh.get(left),
                        right: fresh.get(right),
                        result: fresh.define(b, result),
                        flag: None,
                        op: match op {
                            BinaryOp::Add => ArithOp::Add,
                            _ => return None,
                        },
                        mode: ArithMode::Wrapping,
                    },
                    Inst::Binary {
                        result,
                        op,
                        left,
                        right,
                        fail: None,
                    } if !row.can_fail(b) => Inst::Binary {
                        left: fresh.get(left),
                        right: fresh.get(right),
                        result: fresh.define(b, result),
                        op,
                        fail: None,
                    },
                    Inst::Compare {
                        result,
                        op,
                        left,
                        right,
                    } => Inst::Compare {
                        left: fresh.get(left),
                        right: fresh.get(right),
                        result: fresh.define(b, result),
                        op,
                    },
                    Inst::Convert {
                        result,
                        flag,
                        operand,
                        mode,
                    } if flag.is_none() => Inst::Convert {
                        operand: fresh.get(operand),
                        result: fresh.define(b, result),
                        flag,
                        mode,
                    },
                    Inst::Store { address, value } => Inst::Store {
                        address: addr(address)?,
                        value: fresh.get(value),
                    },
                    Inst::Read {
                        address,
                        result,
                        mode,
                    } => Inst::Read {
                        address: addr(address)?,
                        result: fresh.define(b, result),
                        mode,
                    },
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
                                Step::Element(v) if j + 1 == end => {
                                    let extents =
                                        bounds.get_or_init(|| wf::places::inline_bounds(m, b));
                                    let bound = extents[address.index()].last()?;
                                    if info.ty != PlaceTy::Value(Ty::Scalar(bound.scalar?)) {
                                        return None;
                                    }
                                    let (operand, upper) = if let Some(&(owner, limit, offset)) =
                                        offsets.get(&v)
                                        && (owner == q.header
                                            || membership.as_ref()?.get(block)?.contains(&owner))
                                    {
                                        (limit, bound.length.saturating_sub(offset))
                                    } else if !fresh.rename.contains_key(&v)
                                        && b.values[v.index()] == WORD
                                    {
                                        // The original use is available in the latch. Every path
                                        // definition has already been renamed, so v dominates entry.
                                        (v, bound.length.checked_sub(1)?)
                                    } else {
                                        return None;
                                    };
                                    limits
                                        .entry(operand)
                                        .and_modify(|n| *n = (*n).min(upper))
                                        .or_insert(upper);
                                    Step::Index(fresh.get(v))
                                }
                                Step::Element(_) => return None,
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
                    _ => return None,
                };
                latch.push((inst, b.inst_anchors[at as usize]));
            }
            if !q.inner.is_empty() {
                pieces.push((params, std::mem::take(&mut latch)));
            }
        }
        for (operand, upper) in limits {
            if let Some(n) = constants[operand.index()] {
                if n > upper {
                    return None;
                }
                continue;
            }
            let n = fresh.value(WORD);
            let fits = fresh.value(BOOL);
            guard.push((
                Inst::Const {
                    result: n,
                    bits: upper,
                },
                None,
            ));
            guard.push((
                Inst::Compare {
                    result: fits,
                    op: CompareOp::Le,
                    left: operand,
                    right: n,
                },
                None,
            ));
            predicates.push(fits);
        }
        let eligible = predicates.into_iter().reduce(|left, right| {
            let both = fresh.value(BOOL);
            guard.push((
                Inst::Binary {
                    result: both,
                    op: BinaryOp::BitAnd,
                    left,
                    right,
                    fail: None,
                },
                None,
            ));
            both
        });
        let eligible = eligible.unwrap_or_else(|| {
            let yes = fresh.value(BOOL);
            guard.push((
                Inst::Const {
                    result: yes,
                    bits: 1,
                },
                None,
            ));
            yes
        });
        guard.push((Inst::Call { call: p.call }, None));
        let fast = p.guard + 1;
        let back = b.edges[q.back.index()]
            .args
            .get(&b.pools.values)?
            .iter()
            .map(|&v| fresh.get(v))
            .collect();
        let back = EdgeTo::new(fast, back);
        let mut refund = None;
        let mut refund_block = None;
        let latch_end = if let Some((condition, exit_yes, edge)) = q.early {
            let remaining = fresh.value(WORD);
            let mut rows = vec![(
                Inst::IntArith {
                    result: remaining,
                    flag: None,
                    op: ArithOp::Sub,
                    mode: ArithMode::Saturating,
                    left: q.limit,
                    right: fresh.get(q.next),
                },
                None,
            )];
            let remaining = trip_count(&mut rows, &mut fresh, remaining, q.stride);
            let suffix = if q.steps == 1 {
                remaining
            } else {
                let weight = fresh.value(WORD);
                rows.push((
                    Inst::Const {
                        result: weight,
                        bits: q.steps,
                    },
                    None,
                ));
                let suffix = fresh.value(WORD);
                rows.push((
                    Inst::IntArith {
                        result: suffix,
                        flag: None,
                        op: ArithOp::Mul,
                        mode: ArithMode::Wrapping,
                        left: remaining,
                        right: weight,
                    },
                    None,
                ));
                suffix
            };
            refund = Some(suffix);
            rows.push((
                Inst::Call {
                    call: CallId(p.call.0 + 1),
                },
                None,
            ));
            let edge = &b.edges[edge.index()];
            let args = edge
                .args
                .get(&b.pools.values)?
                .iter()
                .map(|v| fresh.get(*v))
                .collect();
            refund_block = Some(BlockPlan {
                params: vec![],
                rows,
                end: End::Jump(EdgeTo::new(edge.target.index(), args)),
                anchor: None,
            });
            let exit = EdgeTo::new(p.guard + 2 + pieces.len().max(1), vec![]);
            let (yes, no) = if exit_yes { (exit, back) } else { (back, exit) };
            End::Branch(fresh.get(condition), yes, no)
        } else {
            End::Jump(back)
        };
        // The checked header runs once on exit to publish its parameters to
        // the original continuation. It reads the private counter, if any, and compares.
        let mut blocks = vec![
            BlockPlan {
                params: vec![],
                rows: guard,
                end: End::Branch(
                    granted,
                    EdgeTo::new(fast, start_args.to_vec()),
                    EdgeTo::new(q.header, start_args.to_vec()),
                ),
                anchor: None,
            },
            BlockPlan {
                params: fast_params.clone(),
                rows: head,
                end: End::Branch(
                    more,
                    EdgeTo::new(fast + 1, vec![]),
                    EdgeTo::new(q.header, fast_params),
                ),
                anchor: b.blocks[q.header].anchor,
            },
        ];
        if q.inner.is_empty() {
            blocks.push(BlockPlan {
                params: vec![],
                rows: latch,
                end: latch_end,
                anchor: b.blocks[*q.path.last()?].anchor,
            });
        } else {
            let destinations: BTreeMap<_, _> = q
                .path
                .iter()
                .copied()
                .enumerate()
                .map(|(i, h)| (h, fast + 1 + i))
                .collect();
            let edge = |id: EdgeId| {
                let src = &b.edges[id.index()];
                Some(EdgeTo::new(
                    *destinations.get(&src.target.index())?,
                    src.args
                        .get(&b.pools.values)?
                        .iter()
                        .map(|v| fresh.get(*v))
                        .collect(),
                ))
            };
            let mut last = Some(latch_end);
            for (i, (params, rows)) in pieces.into_iter().enumerate() {
                let block = q.path[i];
                let end = if i + 1 == q.path.len() {
                    last.take()?
                } else {
                    match b.terminators[block] {
                        Terminator::Jump(e) => End::Jump(edge(e)?),
                        Terminator::Branch { condition, yes, no }
                            if q.inner.contains_key(&block) =>
                        {
                            End::Branch(fresh.get(condition), edge(yes)?, edge(no)?)
                        }
                        Terminator::Branch { condition, yes, no } => {
                            End::Jump(edge(if constants[condition.index()]? != 0 {
                                yes
                            } else {
                                no
                            })?)
                        }
                        _ => return None,
                    }
                };
                blocks.push(BlockPlan {
                    params,
                    rows,
                    end,
                    anchor: b.blocks[block].anchor,
                });
            }
        }
        blocks.extend(refund_block);
        Some(Self {
            refund,
            values: fresh.types,
            addresses,
            blocks,
            count,
            eligible,
            granted,
        })
    }
}

fn confined(b: &Body, q: &Counted) -> bool {
    // A latch value or address snapshot used after the loop would need a
    // matching live-out on the fast exit. The checked header publishes only
    // its block parameters. Locals stored through addresses remain shared.
    let mut defs = BTreeSet::new();
    for block in q.path.iter().copied().chain(q.early.map(|_| q.header)) {
        defs.extend(
            b.blocks[block]
                .params
                .get(&b.pools.values)
                .unwrap()
                .iter()
                .map(|v| v.index()),
        );
        for inst in b.blocks[block].insts.get(&b.insts).unwrap() {
            extent::visit_operands(
                b,
                inst,
                |_| {},
                |v| {
                    defs.insert(v);
                },
            );
        }
    }
    for (n, block) in b.blocks.iter().enumerate() {
        if q.path.contains(&n) || (q.early.is_some() && n == q.header) {
            continue;
        }
        for inst in block.insts.get(&b.insts).unwrap() {
            let (uses, other_defs) = extent::operands(b, inst);
            if uses.iter().chain(&other_defs).any(|v| defs.contains(v)) {
                return false;
            }
        }
        if extent::terminator_uses(b, n)
            .iter()
            .any(|v| defs.contains(v))
        {
            return false;
        }
    }
    true
}

fn add_call(m: &mut Module, b: &mut Body, op: RtOp, arguments: &[ValueId], returns: &[ValueId]) {
    let signature = op.signature();
    let id = m
        .signatures
        .iter()
        .position(|s| *s == signature)
        .unwrap_or_else(|| {
            m.signatures.push(signature);
            m.signatures.len() - 1
        });
    b.calls.push(CallSite {
        callee: Callee::Runtime(op),
        signature: SigId(id as u32),
        args: PoolRange::push(&mut b.pools.args, arguments.iter().copied().map(Arg::Value)),
        results: PoolRange::push(&mut b.pools.values, returns.iter().copied()),
        fail: None,
        cold: false,
    });
}

fn insert(m: &mut Module, b: &mut Body) {
    let constants = failure::constants(b);
    let locals = body::isolated_locals(b);
    let membership = headers(b);
    let catalog = Counted::catalog(b, &constants, &locals, &membership);
    let mut candidates: Vec<_> = catalog.into_values().collect();
    candidates.sort_by_key(|q| (membership[q.header].len(), q.header));
    let mut covered = BTreeSet::new();
    for q in candidates {
        let header = q.header;
        if covered.contains(&header) || !confined(b, &q) {
            continue;
        }
        let mut entries = b
            .edges
            .iter()
            .enumerate()
            .filter(|(i, e)| *i != q.back.index() && e.target.index() == header);
        let Some((entry, edge)) = entries.next() else {
            continue;
        };
        if entries.next().is_some() {
            continue;
        }
        let start_args = edge.args.get(&b.pools.values).unwrap().to_vec();
        let p = Placement {
            guard: b.blocks.len(),
            first_value: b.values.len() as u32,
            first_address: b.addresses.len() as u32,
            call: CallId(b.calls.len() as u32),
        };
        let Some(v) = Version::derive(m, b, &q, &start_args, &constants, &p) else {
            continue;
        };
        covered.extend(q.inner.keys().copied());
        add_call(
            m,
            b,
            RtOp::ReserveSteps,
            &[v.count, v.eligible],
            &[v.granted],
        );
        if let Some(suffix) = v.refund {
            add_call(m, b, RtOp::RefundSteps, &[suffix], &[]);
        }
        b.values.extend(v.values);
        for (base, steps, ty) in v.addresses {
            b.addresses.push(AddressInfo {
                base,
                steps: PoolRange::push(&mut b.pools.steps, steps),
                ty,
            });
        }
        b.edges[entry].target = BlockId(p.guard as u32);
        b.edges[entry].args = PoolRange::new(0, 0);
        for block in v.blocks {
            block.emit(b)
        }
    }
}

/// Version counted loops only after call-context specialization has chosen
/// the functions that actually charge steps.
pub fn version(m: &mut Module) -> Result<(), String> {
    version_unit(m, &crate::extent::ViewImports::new())
}

/// [`version`] for a separately emitted unit and its resolved view imports.
pub fn version_unit(m: &mut Module, imported: &crate::extent::ViewImports) -> Result<(), String> {
    if m.coverage.is_some() {
        return wf::specialized_unit(m, imported);
    }
    for i in 0..m.functions.len() {
        if !m.functions[i]
            .body
            .as_ref()
            .is_some_and(|b| b.insts.iter().any(|i| matches!(i, Inst::Step { .. })))
        {
            continue;
        }
        let mut body = m.functions[i].body.take().unwrap();
        insert(m, &mut body);
        m.functions[i].body = Some(body);
    }
    wf::specialized_unit(m, imported)
}

pub(crate) fn has_reservation(b: &Body) -> bool {
    b.calls.iter().any(|c| {
        matches!(
            c.callee,
            Callee::Runtime(RtOp::ReserveSteps | RtOp::RefundSteps)
        )
    })
}

/// Checked header and latch already guarded by a CoreIR reservation, and
/// the corresponding prepaid header. The native batching pass must leave
/// the checked copy available for a short window or a failing range.
pub fn guarded_loops(b: &Body) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
    b.blocks.iter().enumerate().filter_map(|(g, block)| {
        let Inst::Call { call } = block.insts.get(&b.insts)?.last()? else {
            return None;
        };
        if b.calls[call.index()].callee != Callee::Runtime(RtOp::ReserveSteps) {
            return None;
        }
        let Terminator::Branch { yes, no, .. } = b.terminators[g] else {
            return None;
        };
        let slow = b.edges[no.index()].target.index();
        let Terminator::Branch { yes: body, .. } = b.terminators[slow] else {
            return None;
        };
        Some((
            slow,
            b.edges[body.index()].target.index(),
            b.edges[yes.index()].target.index(),
        ))
    })
}
