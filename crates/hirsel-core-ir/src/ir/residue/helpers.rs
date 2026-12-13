//! Project a read-only leaf's demands into the caller immediately before the
//! call. Keep the activation, including its stack check, charges and anchors.
//! A storage access can use a view of the proven element lent by the caller.
//! Both bodies must still verify independently, with no assumed entry facts.
use super::*;
use hirsel_core_ids::ContentHash;
use hirsel_core_layout::RecipeRow;
use wf::facts::Removal;

type Edits = BTreeMap<usize, Removal>;

pub(super) fn boundaries(m: &Module, roots: &[FuncId]) -> Vec<Option<&'static str>> {
    let mut why = vec![None; m.functions.len()];
    for &id in roots {
        why[id.index()] = Some("external entry has no caller bound");
    }
    for t in &m.types {
        for f in [t.finalizer, t.clone, t.codec, t.key_codec]
            .into_iter()
            .flatten()
        {
            why[f.0 as usize] = Some("runtime entry has no caller bound");
        }
    }
    for &id in m.placement_targets.values().flatten() {
        why[id.index()] = Some("placement entry has no caller bound");
    }
    for (i, f) in m.functions.iter().enumerate() {
        if f.pack_export {
            why[i] = Some("export has no caller bound");
        }
        let Some(b) = &f.body else { continue };
        for inst in &b.insts {
            if let Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } = *inst
            {
                why[function.index()] = Some("indirect entry has no caller bound");
            }
        }
    }
    why
}

#[derive(Default)]
pub(super) struct Outcome {
    proven: BTreeSet<(FuncId, Option<usize>)>,
    refused: BTreeMap<FuncId, &'static str>,
}

impl Outcome {
    pub(super) fn explain(&self, row: &mut Check<'_>) {
        if row.proven || !matches!(row.kind, "guard" | "arithmetic" | "checked-arithmetic") {
            return;
        }
        if self.proven.contains(&(row.function, row.instruction)) {
            row.proven = true;
            row.reason = None;
            row.fact.push_str(" (verified at every direct call)");
        } else if let Some(&why) = self.refused.get(&row.function) {
            row.reason = Some(why);
        }
    }
}

const EXHAUSTED: &str = "helper specialization budget exhausted";
const UNKNOWN: &str = "caller bound unproven at the call";
const STORAGE: &str = "current carrier or projected storage not verified";

// Only an entry prefix is projected. There is no join, backedge, call or
// write between the actuals and these operations. The optional checked read
// is the first guard, with exactly the same base and index as the projection.
struct Demand {
    edits: Edits,
    element: Option<(AddressId, usize, ValueId)>,
    index_defs: Vec<usize>,
}

fn formal(b: &Body, mut v: ValueId) -> Option<usize> {
    let params = b.blocks[0].params.get(&b.pools.values)?;
    for _ in 0..8 {
        if let Some(i) = params.iter().position(|&p| p == v) {
            return Some(i);
        }
        let a = b.insts.iter().find_map(|inst| match *inst {
            Inst::Pointer { result, address } if result == v => Some(&b.addresses[address.index()]),
            _ => None,
        })?;
        let AddressBase::Value(base) = a.base else {
            return None;
        };
        if a.steps.len != 0 {
            return None;
        }
        v = base;
    }
    None
}

fn root(b: &Body, a: AddressId) -> Option<usize> {
    let a = &b.addresses[a.index()];
    let AddressBase::Value(v) = a.base else {
        return None;
    };
    (a.steps.len == 0).then(|| formal(b, v))?
}

fn demand(b: &Body, sig: &Signature) -> Option<Demand> {
    if !b.calls.is_empty()
        || !b.slots.is_empty()
        || sig.dest.is_some()
        || sig.never
        || !sig.anchors.is_empty()
        || sig.returns_pointer()
        || !sig.params.iter().all(|p| {
            matches!(
                p,
                Param::Value(Ty::Scalar(_))
                    | Param::Address {
                        loan: Loan::View,
                        ..
                    }
            )
        })
        || b.insts.iter().any(|i| {
            !matches!(
                i,
                Inst::StackCheck { fail: None }
                    | Inst::Step { fail: None }
                    | Inst::BuiltinUse { .. }
                    | Inst::Const { .. }
                    | Inst::Compare { .. }
                    | Inst::Binary { fail: None, .. }
                    | Inst::Convert { .. }
                    | Inst::Pointer { .. }
                    | Inst::Address { fail: None, .. }
                    | Inst::Read {
                        mode: ReadMode::Bits,
                        ..
                    }
            )
        })
    {
        return None;
    }
    let mut edits = Edits::new();
    let mut element = None;
    let mut length = None;
    let entry = &b.blocks[0];
    for (i, inst) in entry.insts.get(&b.insts)?.iter().enumerate() {
        let at = entry.insts.start as usize + i;
        match *inst {
            Inst::Binary {
                op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                ..
            } => {
                edits.insert(at, Removal::Arithmetic);
            }
            Inst::Read {
                result, address, ..
            } => {
                let info = &b.addresses[address.index()];
                let AddressBase::Address(a) = info.base else {
                    return None;
                };
                if info.steps.get(&b.pools.steps)? != [Step::Field(0), Step::Seq(SeqWord::Len)] {
                    return None;
                }
                length = Some((result, root(b, a)?));
            }
            Inst::Compare {
                op: CompareOp::Lt,
                result,
                left,
                right,
            } => {
                let Terminator::Branch { condition, yes, no } = b.terminators[0] else {
                    return None;
                };
                let (len, base) = length?;
                let good = b.edges[yes.index()].target.index();
                let bad = b.edges[no.index()].target.index();
                if b.blocks.len() != 3
                    || condition != result
                    || right != len
                    || good == 0
                    || !matches!(b.terminators[good], Terminator::Return(_))
                    || !matches!(
                        b.terminators[bad],
                        Terminator::Raise {
                            cause: RaiseCause::Bounds,
                            cleanup: None,
                        }
                    )
                {
                    return None;
                }
                let index = left;
                for inst in b.blocks[good].insts.get(&b.insts)? {
                    if let Inst::Address { address, .. } = *inst {
                        let info = &b.addresses[address.index()];
                        if let AddressBase::Address(a) = info.base
                            && info.steps.get(&b.pools.steps)? == [Step::Deref, Step::Index(left)]
                            && root(b, a) == Some(base)
                            && matches!(info.ty, PlaceTy::Value(Ty::Scalar(_)))
                        {
                            element = Some((address, base, index));
                            break;
                        }
                    }
                }
                element?;
                edits.insert(at, Removal::Compare(true));
            }
            Inst::Const { .. }
            | Inst::Address { .. }
            | Inst::Pointer { .. }
            | Inst::BuiltinUse { .. }
            | Inst::StackCheck { .. }
            | Inst::Step { .. } => {}
            _ => return None,
        }
    }
    if edits.is_empty()
        || (element.is_none()
            && (b.blocks.len() != 1 || !matches!(b.terminators[0], Terminator::Return(_))))
    {
        return None;
    }
    // A computed subscript can be lent too. Only copy its pure scalar
    // dependency slice. Loads (including the length) stay in the helper.
    let mut index_defs = Vec::new();
    if let Some((_, _, index)) = element {
        let mut needed = BTreeSet::from([index]);
        for (i, inst) in entry.insts.get(&b.insts)?.iter().enumerate().rev() {
            match *inst {
                Inst::Const { result, .. } if needed.remove(&result) => {}
                Inst::Binary {
                    result,
                    left,
                    right,
                    ..
                } if needed.remove(&result) => {
                    needed.extend([left, right]);
                }
                _ => continue,
            }
            index_defs.push(entry.insts.start as usize + i);
        }
        let params = entry.params.get(&b.pools.values)?;
        if !needed.iter().all(|v| params.contains(v)) {
            return None;
        }
        index_defs.reverse();
    }
    Some(Demand {
        edits,
        element,
        index_defs,
    })
}

fn insert(b: &mut Body, at: usize, rows: Vec<Inst>, anchor: Option<Anchor>) {
    let n = rows.len() as u32;
    for block in &mut b.blocks {
        let r = &mut block.insts;
        if r.start > at as u32 {
            r.start += n;
        } else if r.start + r.len > at as u32 {
            r.len += n;
        }
    }
    b.inst_anchors
        .splice(at..at, std::iter::repeat_n(anchor, n as usize));
    b.insts.splice(at..at, rows);
}

fn address(b: &mut Body, base: AddressId, steps: &[Step], ty: PlaceTy) -> AddressId {
    let id = AddressId(b.addresses.len() as u32);
    b.addresses.push(AddressInfo {
        base: AddressBase::Address(base),
        steps: PoolRange::push(&mut b.pools.steps, steps.iter().copied()),
        ty,
    });
    id
}

// This copy exists only for the pre-operation checker. In particular no
// length load or potentially failing operation is hoisted in executable IR.
fn project(caller: &mut Body, call: CallId, at: usize, b: &Body, demand: &Demand) -> Option<Edits> {
    let args = caller.calls[call.index()]
        .args
        .get(&caller.pools.args)?
        .to_vec();
    let mut values = BTreeMap::new();
    for (&v, arg) in b.blocks[0].params.get(&b.pools.values)?.iter().zip(&args) {
        if let Arg::Value(actual) = *arg {
            values.insert(v, actual);
        }
    }
    let mut rows = Vec::new();
    let mut edits = Edits::new();
    let entry = b.blocks[0].insts;
    for (i, inst) in entry.get(&b.insts)?.iter().enumerate() {
        let result = ValueId(caller.values.len() as u32);
        let (old, mapped) = match *inst {
            Inst::Read {
                result: old,
                address: a,
                ..
            } => {
                let info = &b.addresses[a.index()];
                let AddressBase::Address(parent) = info.base else {
                    return None;
                };
                let Arg::Address(actual) = args[root(b, parent)?] else {
                    return None;
                };
                let a = address(caller, actual, info.steps.get(&b.pools.steps)?, info.ty);
                rows.push(Inst::Address {
                    address: a,
                    fail: None,
                });
                (
                    old,
                    Inst::Read {
                        result,
                        address: a,
                        mode: ReadMode::Bits,
                    },
                )
            }
            Inst::Const { result: old, bits } => (old, Inst::Const { result, bits }),
            Inst::Binary {
                result: old,
                op,
                left,
                right,
                ..
            } => (
                old,
                Inst::Binary {
                    result,
                    op,
                    left: *values.get(&left)?,
                    right: *values.get(&right)?,
                    fail: None,
                },
            ),
            Inst::Compare {
                result: old,
                op,
                left,
                right,
            } => (
                old,
                Inst::Compare {
                    result,
                    op,
                    left: *values.get(&left)?,
                    right: *values.get(&right)?,
                },
            ),
            _ => continue,
        };
        caller.values.push(b.values[old.index()]);
        values.insert(old, result);
        if let Some(&edit) = demand.edits.get(&(entry.start as usize + i)) {
            edits.insert(at + rows.len(), edit);
        }
        rows.push(mapped);
    }
    insert(caller, at, rows, None);
    (edits.len() == demand.edits.len()).then_some(edits)
}

fn variant(m: &mut Module, id: FuncId, demand: &Demand) -> Function {
    let mut f = m.functions[id.index()].clone();
    let b = f.body.as_mut().unwrap();
    if let Some((a, _, _)) = demand.element {
        let info = &mut b.addresses[a.index()];
        let place = info.ty;
        let mut sig = m.signatures[f.signature.index()].clone();
        sig.params.push(Param::Address {
            loan: Loan::View,
            place,
        });
        f.signature = m.intern_signature(sig);
        let v = ValueId(b.values.len() as u32);
        b.values
            .push(Ty::Ptr(m.intern_pointee(Pointee::Place(place))));
        let mut params = b.blocks[0].params.get(&b.pools.values).unwrap().to_vec();
        params.push(v);
        b.blocks[0].params = PoolRange::push(&mut b.pools.values, params);
        info.base = AddressBase::Value(v);
        info.steps = PoolRange::EMPTY;
    }
    planner::rewrite(b, demand.edits.clone());
    f
}

fn redirect(caller: &mut Body, at: usize, target: FuncId, f: &Function, demand: &Demand) {
    let Inst::Call { call } = caller.insts[at] else {
        unreachable!("selected call indices are rewritten in descending order")
    };
    let i = call.index();
    if let Some((a, base, index)) = demand.element {
        let mut args = caller.calls[i]
            .args
            .get(&caller.pools.args)
            .unwrap()
            .to_vec();
        let Arg::Address(base) = args[base] else {
            unreachable!("the verified length is read from a view argument")
        };
        let b = f.body.as_ref().unwrap();
        let mut rows = Vec::new();
        let mut actuals: BTreeMap<_, _> = b.blocks[0]
            .params
            .get(&b.pools.values)
            .unwrap()
            .iter()
            .zip(&args)
            .filter_map(|(&v, arg)| match *arg {
                Arg::Value(actual) => Some((v, actual)),
                _ => None,
            })
            .collect();
        // The entire demand was independently proved before the call.
        // Its variant contains only non-trapping copies of these operations.
        for &def in &demand.index_defs {
            let result = ValueId(caller.values.len() as u32);
            let (old, copy) = match b.insts[def] {
                Inst::Const { result: old, bits } => (old, Inst::Const { result, bits }),
                Inst::IntArith {
                    result: old,
                    op,
                    left,
                    right,
                    mode: ArithMode::Wrapping,
                    flag: None,
                } => (
                    old,
                    Inst::IntArith {
                        result,
                        op,
                        left: actuals[&left],
                        right: actuals[&right],
                        mode: ArithMode::Wrapping,
                        flag: None,
                    },
                ),
                _ => {
                    unreachable!("only verified arithmetic and constants define a projected index")
                }
            };
            actuals.insert(old, result);
            caller.values.push(b.values[old.index()]);
            rows.push(copy);
        }
        let index = actuals[&index];
        let ty = b.addresses[a.index()].ty;
        // A u8 sequence has unit stride. Use the byte projection so storage
        // validation can discharge a wider non-wrapping caller span as well.
        let projection = if ty == PlaceTy::Value(Ty::Scalar(Scalar::U8)) {
            Step::Byte(index)
        } else {
            Step::Index(index)
        };
        let element = address(caller, base, &[Step::Deref, projection], ty);
        args.push(Arg::Address(element));
        caller.calls[i].args = PoolRange::push(&mut caller.pools.args, args);
        rows.push(Inst::Address {
            address: element,
            fail: None,
        });
        insert(caller, at, rows, caller.inst_anchors[at]);
    }
    caller.calls[i].callee = Callee::Direct(target);
    caller.calls[i].signature = f.signature;
}

const MAX_SITES: usize = 16;
const MAX_ATTEMPTS: usize = 128;
const MAX_VARIANT_ROWS: usize = 512;
// One attempt clones the caller and projects at most the leaf's entry.
// Keep the former worst-case instruction budget (eight 512+64 bodies),
// but spend it on up to sixteen smaller projections in the same caller.
const MAX_CALLER_ROWS: usize = 8 * (512 + 64);
const MAX_CALLER_ATTEMPTS: usize = 16;
const MAX_LEAF_ROWS: usize = 128;

fn bounded(b: &Body, limit: usize) -> bool {
    b.insts.len() <= limit
        && b.blocks.len() <= limit / 3
        && b.values.len() <= limit * 2
        && b.addresses.len() <= limit
        && b.pools.steps.len() <= limit * 4
        && b.pools.args.len() <= limit * 4
        && b.pools.values.len() <= limit * 4
        && b.pools.arms.len() <= limit
        && b.edges.len() <= limit
        && b.calls.len() <= limit
}

pub(super) fn apply(
    m: &mut Module,
    roots: &[FuncId],
    recipes: &[RecipeRow],
    outcome: &mut Outcome,
) {
    if m.external_call_sites
        || m.pack_module
        || m.track_pack_owners
        || m.coverage.is_some()
        || !m.code_variants.is_empty()
        || !step_contexts::self_contained(m)
    {
        return;
    }
    let open = boundaries(m, roots);
    // A leaf cannot participate in a call cycle. No variant is itself a
    // candidate. A single scan bounds fan-in even for very popular callees.
    let mut calls = BTreeMap::<FuncId, Vec<(usize, CallId)>>::new();
    for (i, f) in m.functions.iter().enumerate() {
        let Some(b) = &f.body else { continue };
        for inst in &b.insts {
            if let Inst::Call { call } = *inst
                && let Callee::Direct(id) = b.calls[call.index()].callee
                && open[id.index()].is_none()
            {
                let sites = calls.entry(id).or_default();
                if sites.len() <= MAX_SITES {
                    sites.push((i, call));
                }
            }
        }
    }
    let mut attempts = MAX_ATTEMPTS;
    let mut growth = MAX_VARIANT_ROWS;
    let mut per_caller = BTreeMap::<usize, (usize, usize)>::new();
    for (id, sites) in calls {
        let f = &m.functions[id.index()];
        let Some(b) = &f.body else { continue };
        if f.cold || f.versioned || !b.calls.is_empty() {
            continue;
        }
        if !bounded(b, MAX_LEAF_ROWS) || sites.len() > MAX_SITES || attempts < sites.len() {
            outcome.refused.insert(id, EXHAUSTED);
            continue;
        }
        let Some(d) = demand(b, &m.signatures[f.signature.index()]) else {
            continue;
        };
        let mut selected = BTreeMap::<usize, Vec<usize>>::new();
        let mut reason = UNKNOWN;
        for &(i, call) in &sites {
            let caller = &m.functions[i];
            let body = caller.body.as_ref().unwrap();
            let (count, work) = per_caller.entry(i).or_default();
            if *count >= MAX_CALLER_ATTEMPTS
                || !bounded(body, 512)
                || *work + body.insts.len() + b.insts.len() > MAX_CALLER_ROWS
            {
                reason = EXHAUSTED;
                continue;
            }
            // A CallId is a descriptor, potentially shared across evaluations.
            // Retarget only a descriptor with one instruction.
            let mut uses = body
                .insts
                .iter()
                .enumerate()
                .filter(|(_, inst)| **inst == Inst::Call { call });
            let Some((at, _)) = uses.next() else { continue };
            if uses.next().is_some() || body.calls[call.index()].cold {
                continue;
            }
            attempts -= 1;
            *count += 1;
            *work += body.insts.len() + b.insts.len();
            let mut proof = body.clone();
            let Some(edits) = project(&mut proof, call, at, b, &d) else {
                continue;
            };
            let sig = &m.signatures[caller.signature.index()];
            match wf::facts::try_removals(m, sig, &proof, recipes, edits.clone()) {
                Ok(verified) if verified == edits => selected.entry(i).or_default().push(at),
                Err(wf::Error::Limit(_)) => reason = EXHAUSTED,
                Err(_) => reason = STORAGE,
                _ => {}
            }
        }
        let n = selected.values().map(Vec::len).sum::<usize>();
        if n == 0 {
            outcome.refused.insert(id, reason);
            continue;
        }
        let all = n == sites.len();
        let cost = n * (usize::from(d.element.is_some()) + d.index_defs.len())
            + if all {
                0
            } else {
                b.insts.len() + b.blocks.len()
            };
        if cost > growth {
            outcome.refused.insert(id, EXHAUSTED);
            continue;
        }
        // Build both sides off to the side. The original signature may be
        // replaced only when every use is rewritten in the same transaction.
        let sizes = (m.signatures.len(), m.pointees.len());
        let fast = variant(m, id, &d);
        let target = if all {
            id
        } else {
            FuncId(m.functions.len() as u32)
        };
        let mut callers = Vec::new();
        for (i, ats) in selected {
            let mut candidate = m.functions[i].body.clone().unwrap();
            for at in ats.into_iter().rev() {
                redirect(&mut candidate, at, target, &fast, &d);
            }
            callers.push((i, candidate));
        }
        let old = if all {
            Some(std::mem::replace(&mut m.functions[id.index()], fast))
        } else {
            m.functions.push(fast);
            None
        };
        let fast = &m.functions[target.index()];
        let changed = std::iter::once((fast.signature, fast.body.as_ref().unwrap()))
            .chain(callers.iter().map(|(i, b)| (m.functions[*i].signature, b)));
        if !wf::metering::check_bodies(m, changed).is_empty() {
            if let Some(old) = old {
                m.functions[id.index()] = old;
            } else {
                m.functions.pop();
            }
            m.signatures.truncate(sizes.0);
            m.pointees.truncate(sizes.1);
            outcome.refused.insert(id, STORAGE);
            continue;
        }
        if all {
            for (&at, &edit) in &d.edits {
                outcome
                    .proven
                    .insert((id, (edit == Removal::Arithmetic).then_some(at)));
            }
        } else {
            let key = ContentHash::of_parts(
                "hirsel.proven-arguments.v1",
                [m.code_identity(id).0.as_slice()],
            );
            m.code_variants.insert(target, key);
            outcome
                .refused
                .insert(id, "mixed callers retain the checked entry");
        }
        for (i, body) in callers {
            m.functions[i].body = Some(body);
        }
        growth -= cost;
    }
}
