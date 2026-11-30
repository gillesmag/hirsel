//! A guarded loop has a reserve block, a fast header and a fast latch.
//! The original header and latch still handle a short window or a range miss.
use super::*;
use hirsel_core_layout::Scalar;

const WORD: Ty = Ty::Scalar(Scalar::U64);
const BOOL: Ty = Ty::Scalar(Scalar::Bool);

mod counted;
use counted::Counted;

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
        let mut addresses = Vec::new();
        let mut remap = BTreeMap::new();
        let mut limits = BTreeMap::<ValueId, u64>::new();
        let mut predicates = Vec::new();
        let mut offsets = BTreeMap::from([(q.index, 0u64)]);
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
        for at in rows() {
            let row = &b.insts[at as usize];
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
                    let offset = [(left, right), (right, left)]
                        .into_iter()
                        .find_map(|(v, k)| offsets.get(&v)?.checked_add(constants[k.index()]?));
                    if let Some(d) = offset {
                        offsets.insert(result, d);
                        if d > 1 {
                            let upper = u64::MAX - (d - 1);
                            limits
                                .entry(q.limit)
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
                                let (operand, upper) = if let Some(&offset) = offsets.get(&v) {
                                    (q.limit, bound.length.saturating_sub(offset))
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
        for (operand, upper) in limits {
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
                    mode: ArithMode::Wrapping,
                    left: q.limit,
                    right: fresh.get(q.next),
                },
                None,
            )];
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
            let exit = EdgeTo::new(p.guard + 3, vec![]);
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
            BlockPlan {
                params: vec![],
                rows: latch,
                end: latch_end,
                anchor: b.blocks[*q.path.last()?].anchor,
            },
        ];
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
    let original = b.blocks.len();
    let membership = headers(b);
    for header in 0..original {
        if membership[header] != [header] {
            continue;
        }
        let Some(q) = Counted::recognize(b, header, &constants, &locals) else {
            continue;
        };
        if !confined(b, &q) {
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

pub(crate) fn verify(m: &Module, b: &Body) -> Result<(), String> {
    let invalid = || "loop reservation does not cover its fast path".to_string();
    let constants = failure::constants(b);
    let locals = body::isolated_locals(b);
    let mut incoming = vec![BTreeSet::new(); b.blocks.len()];
    let mut guards = BTreeMap::new();
    let mut refunds = BTreeSet::new();
    for (i, block) in b.blocks.iter().enumerate() {
        for_each_successor(b, i, |j| {
            incoming[j.index()].insert(i);
        });
        for inst in block.insts.get(&b.insts).unwrap() {
            if let Inst::Call { call } = inst
                && matches!(
                    b.calls[call.index()].callee,
                    Callee::Runtime(RtOp::ReserveSteps | RtOp::RefundSteps)
                )
                && guards.insert(*call, i).is_some()
            {
                return Err(invalid());
            }
        }
    }
    for (i, call) in b.calls.iter().enumerate() {
        if call.callee != Callee::Runtime(RtOp::ReserveSteps) {
            continue;
        }
        let call_id = CallId(i as u32);
        let g = *guards.get(&call_id).ok_or_else(invalid)?;
        let fast = g + 1;
        let latch = g + 2;
        if latch >= b.blocks.len()
            || incoming[fast] != BTreeSet::from([g, latch])
            || incoming[latch] != BTreeSet::from([fast])
        {
            return Err(invalid());
        }
        let Terminator::Branch { no, .. } = b.terminators[g] else {
            return Err(invalid());
        };
        let slow = &b.edges[no.index()];
        let q =
            Counted::recognize(b, slow.target.index(), &constants, &locals).ok_or_else(invalid)?;
        if (g..=latch).contains(&q.header)
            || q.path.iter().any(|i| (g..=latch).contains(i))
            || !confined(b, &q)
        {
            return Err(invalid());
        }
        let Some(Inst::IntArith { result, .. } | Inst::Read { result, .. }) =
            b.blocks[g].insts.get(&b.insts).and_then(|r| r.first())
        else {
            return Err(invalid());
        };
        let first_address = b.blocks[latch]
            .insts
            .get(&b.insts)
            .unwrap()
            .iter()
            .find_map(|i| {
                if let Inst::Address { address, .. } = i {
                    Some(address.0)
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let p = Placement {
            guard: g,
            first_value: result.0,
            first_address,
            call: call_id,
        };
        let v = Version::derive(
            m,
            b,
            &q,
            slow.args.get(&b.pools.values).unwrap(),
            &constants,
            &p,
        )
        .ok_or_else(invalid)?;
        if let Some(suffix) = v.refund {
            let refund = CallId(call_id.0 + 1);
            let block = latch + 1;
            let call = b.calls.get(refund.index()).ok_or_else(invalid)?;
            if incoming.get(block) != Some(&BTreeSet::from([latch]))
                || guards.get(&refund) != Some(&block)
                || call.callee != Callee::Runtime(RtOp::RefundSteps)
                || call.args.get(&b.pools.args) != Some(&[Arg::Value(suffix)][..])
                || !refunds.insert(refund)
            {
                return Err(invalid());
            }
        }
        let first = p.first_value as usize;
        if b.values.get(first..first + v.values.len()) != Some(&v.values[..])
            || call.args.get(&b.pools.args)
                != Some(&[Arg::Value(v.count), Arg::Value(v.eligible)][..])
            || call.results.get(&b.pools.values) != Some(&[v.granted][..])
            || !v
                .blocks
                .iter()
                .enumerate()
                .all(|(i, p)| p.matches(b, g + i))
        {
            return Err(invalid());
        }
        for (i, (base, steps, ty)) in v.addresses.iter().enumerate() {
            let id = AddressId(first_address + i as u32);
            let a = b.addresses.get(id.index()).ok_or_else(invalid)?;
            if a.base != *base
                || a.ty != *ty
                || a.steps.get(&b.pools.steps) != Some(steps.as_slice())
            {
                return Err(invalid());
            }
            for (j, block) in b.blocks.iter().enumerate() {
                if j == latch {
                    continue;
                }
                let name = b.values.len() + id.index();
                if block.insts.get(&b.insts).unwrap().iter().any(|i| {
                    let (uses, defs) = extent::operands(b, i);
                    uses.contains(&name) || defs.contains(&name)
                }) || extent::terminator_uses(b, j).contains(&name)
                {
                    return Err(invalid());
                }
            }
        }
    }
    if b.calls.iter().enumerate().any(|(i, c)| {
        c.callee == Callee::Runtime(RtOp::RefundSteps) && !refunds.contains(&CallId(i as u32))
    }) {
        return Err(invalid());
    }
    Ok(())
}
