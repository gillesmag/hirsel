//! A direct call can keep its result in the input allocation. Its private entry
//! either fills the ordinary destination or reports a fixed byte displacement
//! into the input. An explicit pointer join keeps both homes live in the caller.
use super::*;
use hirsel_core_ids::ContentHash;
use hirsel_core_layout::{FieldTy, Layout, RecipeRow, Repr, Row, Scalar};

#[derive(Clone, Copy)]
struct Candidate {
    parameter: usize,
    ty: TypeId,
    bytes: u64,
    source: TypeId,
}

fn candidate(m: &Module, recipes: &[RecipeRow], f: &Function) -> Option<Candidate> {
    let sig = &m.signatures[f.signature.index()];
    let ty = sig.dest?;
    let Layout::Fixed(layout) = &recipes[ty.index()].layout else {
        return None;
    };
    if layout.size <= native_layout::REGISTER_RECORD_BYTES
        || m.types[ty.index()].repr != Repr::Own
        || !sig.results.is_empty()
        || f.pack_export
        || sig.never
    {
        return None;
    }
    let parameter = match sig.anchors.as_slice() {
        &[i] if matches!(
            sig.params[i as usize],
            Param::Address {
                loan: Loan::View,
                ..
            }
        ) =>
        {
            i as usize
        }
        [] => sig.params.iter().position(|p| {
            *p == Param::Address {
                loan: Loan::Take,
                place: PlaceTy::Declared(ty),
            }
        })?,
        _ => return None,
    };
    let Param::Address {
        place: PlaceTy::Declared(source),
        ..
    } = sig.params[parameter]
    else {
        return None;
    };
    if m.types[source.index()].repr != Repr::Own {
        return None;
    }
    Some(Candidate {
        parameter,
        ty,
        bytes: layout.size,
        source,
    })
}

fn pointers(b: &Body) -> Vec<Option<AddressId>> {
    let mut pointers = vec![None; b.values.len()];
    for inst in &b.insts {
        if let Inst::Pointer { result, address } = *inst {
            pointers[result.index()] = Some(address);
        }
    }
    // A block parameter fed the same pointer by every incoming edge preserves
    // that place. This includes the success continuation of a refutable match.
    for (index, block) in b.blocks.iter().enumerate().skip(1) {
        for (k, &param) in block
            .params
            .get(&b.pools.values)
            .unwrap()
            .iter()
            .enumerate()
        {
            if b.values[param.index()] != Ty::Ptr {
                continue;
            }
            let mut incoming = b
                .edges
                .iter()
                .filter(|e| e.target.index() == index)
                .map(|e| e.args.get(&b.pools.values).unwrap()[k]);
            if let Some(first) = incoming.next()
                && incoming.all(|v| v == first)
            {
                pointers[param.index()] = pointers[first.index()];
            }
        }
    }
    pointers
}

/// Fixed inline projections stay in the incoming allocation. Following a holder,
/// reading memory for a pointer, or joining a different base ends the proof.
fn root(b: &Body, p: &[Option<AddressId>], mut a: AddressId) -> Option<AddressBase> {
    for _ in 0..=b.addresses.len() {
        let at = &b.addresses[a.index()];
        if !at
            .steps
            .get(&b.pools.steps)?
            .iter()
            .all(|s| matches!(s, Step::Field(_) | Step::CaseField { .. }))
        {
            return None;
        }
        a = match at.base {
            AddressBase::Address(x) => x,
            AddressBase::Value(v) if p[v.index()].is_some() => p[v.index()]?,
            base => return Some(base),
        };
    }
    None
}

/// Recover the type and byte displacement from the formal. Each pointer cast must
/// preserve the exact declared row. An inline case field has a fixed offset even
/// when a different successor handles the inactive case.
fn displacement(
    b: &Body,
    rows: &[Row],
    recipes: &[RecipeRow],
    p: &[Option<AddressId>],
    c: Candidate,
    base: ValueId,
    from: AddressId,
) -> Option<u64> {
    let mut chain = Vec::new();
    let mut address = from;
    loop {
        if chain.len() > b.addresses.len() {
            return None;
        }
        chain.push(address);
        match b.addresses[address.index()].base {
            AddressBase::Address(parent) => address = parent,
            AddressBase::Value(v) if v == base => break,
            AddressBase::Value(v) => address = p[v.index()]?,
            AddressBase::Slot(_) => return None,
        }
    }
    let mut ty = c.source;
    let mut offset = 0u64;
    for a in chain.into_iter().rev() {
        let a = &b.addresses[a.index()];
        for step in a.steps.get(&b.pools.steps)? {
            let (case, field) = match *step {
                Step::Field(f) => (None, f),
                Step::CaseField { case, field } => (Some(case), field),
                _ => return None,
            };
            let Layout::Fixed(layout) = &recipes[ty.index()].layout else {
                return None;
            };
            offset =
                offset.checked_add(layout.offsets[case.unwrap_or(0) as usize][field as usize])?;
            let FieldTy::Inline(next) = rows[ty.index()].fields(case)?.get(field as usize)?.ty
            else {
                return None;
            };
            ty = TypeId(next.0);
            if rows[ty.index()].repr != Repr::Own {
                return None;
            }
        }
        if a.ty != PlaceTy::Declared(ty) {
            return None;
        }
    }
    (ty == c.ty).then_some(offset)
}

const MATERIALIZED: u64 = u64::MAX;
const OFFSET: Ty = Ty::Scalar(Scalar::U64);

fn value(b: &mut Body, ty: Ty) -> ValueId {
    let id = ValueId(b.values.len() as u32);
    b.values.push(ty);
    id
}

/// Every derived address of this formal is used only to access its bytes.
pub(super) fn memory_only(b: &Body, formal: ValueId, writable: bool) -> bool {
    let from = provenance_with_result(b, Some(formal));
    let names_formal = |u: usize| from[u].contains(&(b.slots.len() as u32));
    let n = b.values.len();
    for inst in &b.insts {
        if matches!(inst, Inst::Pointer { .. } | Inst::Address { .. }) {
            continue;
        }
        let mut valid = true;
        visit_operands(
            b,
            inst,
            |u| {
                if names_formal(u) {
                    valid &= match *inst {
                        Inst::Read {
                            address,
                            mode: ReadMode::Bits,
                            ..
                        }
                        | Inst::Case { address, .. } => u == n + address.index(),
                        Inst::Copy { from, to, .. } => {
                            (u == n + from.index() && from != to) || writable && u == n + to.index()
                        }
                        Inst::Store { address, .. } | Inst::SetCase { address, .. } => {
                            writable && u == n + address.index()
                        }
                        _ => false,
                    };
                }
            },
            |_| {},
        );
        if !valid {
            return false;
        }
    }
    b.terminators.iter().enumerate().all(|(bi, t)| {
        // Edge arguments are followed through their parameters by provenance.
        matches!(
            t,
            Terminator::Jump(_) | Terminator::Branch { .. } | Terminator::Switch { .. }
        ) || !terminator_uses(b, bi).into_iter().any(names_formal)
    })
}

fn returning(b: &mut Body, c: Candidate, rows: &[Row], recipes: &[RecipeRow]) -> bool {
    let params = b.blocks[0].params.get(&b.pools.values).unwrap();
    let dest = params[0];
    let input = params[1 + c.parameter];
    let p = pointers(b);
    let mut lengths = failure::constants(b);
    for inst in &b.insts {
        if let Inst::LayoutConst {
            result,
            query: LayoutQuery::HeldSize(t),
        } = *inst
            && t == c.ty
        {
            lengths[result.index()] = Some(c.bytes);
        }
    }
    let fixed_entry =
        predecessors(b)[0].is_empty() && memory_only(b, input, false) && memory_only(b, dest, true);
    let mut any = false;
    let mut insts = Vec::new();
    let mut anchors = Vec::new();
    for bi in 0..b.blocks.len() {
        let block = &b.blocks[bi];
        let original = block.insts;
        let start = insts.len();
        insts.extend_from_slice(original.get(&b.insts).unwrap());
        anchors.extend_from_slice(
            &b.inst_anchors[original.start as usize..(original.start + original.len) as usize],
        );
        if matches!(b.terminators[bi], Terminator::Return(_)) {
            let tail = insts[start..]
                .iter()
                .rposition(|i| !matches!(i, Inst::StorageDead { .. }))
                .map(|j| start + j);
            let mut bits = MATERIALIZED;
            let result = value(b, OFFSET);
            if fixed_entry
                && let Some(at) = tail
                && let Inst::Copy { to, from, bytes } = insts[at]
                && lengths[bytes.index()] == Some(c.bytes)
                && b.addresses[to.index()].ty == PlaceTy::Declared(c.ty)
                && return_slots::whole_base(b, &p, to) == Some(AddressBase::Value(dest))
                && let Some(offset) = displacement(b, rows, recipes, &p, c, input, from)
            {
                bits = offset;
                any = true;
                insts[at] = Inst::Const { result, bits };
            } else {
                insts.push(Inst::Const { result, bits });
                anchors.push(b.blocks[bi].anchor);
            }
            b.terminators[bi] = Terminator::Return(PoolRange::push(&mut b.pools.values, [result]));
        }
        b.blocks[bi].insts = PoolRange::new(start as u32, (insts.len() - start) as u32);
    }
    b.insts = insts;
    b.inst_anchors = anchors;
    any
}

fn private_name(symbol: &str) -> ContentHash {
    ContentHash::of_parts("hirsel.native.result-place.v1", [symbol.as_bytes()])
}

/// `internal` identifies declarations resolved to units emitted by this compiler.
/// Unresolved providers and external declarations use their published symbol.
pub fn specialize_results(
    m: &mut Module,
    recipes: &[RecipeRow],
    symbols: &mut Vec<String>,
    internal: impl Fn(FuncId) -> bool,
    separate: bool,
) {
    if m.external_call_sites
        || m.coverage.is_some()
        || m.law_observation
        || m.store_teardown
        || m.pack_module
        || m.track_pack_owners
        || !m.step_free.is_empty()
        || m.functions
            .iter()
            .filter_map(|f| f.body.as_ref())
            .any(|b| !b.parked_returns.is_empty())
    {
        return;
    }
    let count = m.functions.len();
    let mut private = vec![None; count];
    for i in 0..count {
        let original = FuncId(i as u32);
        let f = &m.functions[i];
        if f.body.is_none() && !internal(original) {
            continue;
        }
        let Some(c) = candidate(m, recipes, f) else {
            continue;
        };
        let mut twin = f.clone();
        if let Some(b) = &f.body
            && let Some(forwarded) =
                input_slots::forward_body(m, recipes, &m.signatures[f.signature.index()], b)
        {
            twin.body = Some(forwarded);
        }
        let lends = twin
            .body
            .as_mut()
            .is_some_and(|b| returning(b, c, &m.types, recipes));
        // A separate caller binds a private entry by signature. A closed image
        // knows its bodies and emits only entries that can actually lend.
        if !separate && !lends {
            continue;
        }
        let mut sig = m.signatures[f.signature.index()].clone();
        sig.results.push(OFFSET);
        let signature = m
            .signatures
            .iter()
            .position(|s| *s == sig)
            .unwrap_or_else(|| {
                m.signatures.push(sig);
                m.signatures.len() - 1
            });
        twin.signature = SigId(signature as u32);
        let id = FuncId(m.functions.len() as u32);
        let hash = private_name(&symbols[i]);
        symbols.push(crate::symbol(hash));
        m.code_variants.insert(id, hash);
        private[i] = Some(Entry {
            function: id,
            signature: twin.signature,
            candidate: c,
            lends,
        });
        m.functions.push(twin);
    }
    if !private.iter().any(Option::is_some) {
        return;
    }
    let mut readers = HashMap::new();
    let plans = m.functions[..count]
        .iter()
        .map(|f| {
            f.body.as_ref().map_or_else(Vec::new, |body| {
                plan_calls(
                    body,
                    m,
                    recipes,
                    &m.signatures[f.signature.index()],
                    &private,
                    &mut readers,
                )
            })
        })
        .collect::<Vec<_>>();
    for (f, edits) in m.functions.iter_mut().zip(plans) {
        if !edits.is_empty() {
            apply_calls(f.body.as_mut().unwrap(), edits);
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    function: FuncId,
    signature: SigId,
    candidate: Candidate,
    lends: bool,
}

fn may_lend_to(producer: FuncId, consumer: FuncId, entries: &[Option<Entry>]) -> bool {
    // A lending exit proves that this implementation cannot observe either
    // carrier's address. A different consumer requires its own body proof.
    producer == consumer || entries[consumer.index()].is_some_and(|entry| entry.lends)
}

type Use = (usize, usize, usize);

/// A mutable formal is exclusive but not frozen. Its bytes remain unchanged
/// over a same-block sequence of loads and scalar operations. A copy to a
/// private frame slot cannot reach the incoming allocation.
fn read_window(b: &Body, pointers: &[Option<AddressId>], start: usize, end: usize) -> bool {
    b.insts[start..end].iter().all(|inst| match *inst {
        Inst::Const { .. }
        | Inst::LayoutConst { .. }
        | Inst::Pointer { .. }
        | Inst::Address { .. }
        | Inst::Case { .. }
        | Inst::Read {
            mode: ReadMode::Bits,
            ..
        }
        | Inst::Compare { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. } => true,
        Inst::Copy { to, .. } => matches!(
            return_slots::whole_base(b, pointers, to),
            Some(AddressBase::Slot(_))
        ),
        _ => false,
    })
}

fn fresh_local(
    b: &Body,
    uses: &[Use],
    block: usize,
    at_call: usize,
    input: AddressId,
    producer: FuncId,
    entries: &[Option<Entry>],
) -> bool {
    let n = b.values.len();
    uses.iter().all(|&(use_block, at, name)| {
        if at == usize::MAX || (use_block == block && at > at_call) {
            return false;
        }
        if at == at_call {
            return name == n + input.index();
        }
        match b.insts[at] {
            Inst::StorageLive { .. }
            | Inst::StorageDead { .. }
            | Inst::Address { .. }
            | Inst::Pointer { .. }
            | Inst::Case { .. }
            | Inst::Read {
                mode: ReadMode::Bits,
                ..
            }
            | Inst::Copy { .. }
            | Inst::SetCase { .. } => true,
            Inst::Store { address, .. } => name == n + address.index(),
            Inst::Call { call } => {
                let site = &b.calls[call.index()];
                let Callee::Direct(previous) = site.callee else {
                    return false;
                };
                let args = site.args.get(&b.pools.args).unwrap();
                let Some(Arg::Address(dest)) = args.first() else {
                    return false;
                };
                // A call may have kept the address of its destination. Reuse
                // it only when that particular producer cannot have done so.
                entries[previous.index()].is_some()
                    && may_lend_to(producer, previous, entries)
                    && name == n + dest.index()
                    && !args[1..].contains(&args[0])
            }
            _ => false,
        }
    })
}

/// Only a view formal whose actual body consumes bytes can receive a projected
/// snapshot at a different address. In particular a foreign or escaping argument
/// keeps its independent materialization.
fn reads_argument(
    m: &Module,
    cache: &mut HashMap<(FuncId, usize), bool>,
    b: &Body,
    call: CallId,
    name: usize,
) -> bool {
    let site = &b.calls[call.index()];
    let Callee::Direct(f) = site.callee else {
        return false;
    };
    let sig = &m.signatures[site.signature.index()];
    let args = site.args.get(&b.pools.args).unwrap();
    let mut matches = args
        .iter()
        .enumerate()
        .filter(|(_, arg)| matches!(arg, Arg::Address(a) if name == b.values.len() + a.index()));
    let Some((i, _)) = matches.next() else {
        return false;
    };
    if matches.next().is_some() {
        return false;
    }
    let Some(param) = i
        .checked_sub(usize::from(sig.dest.is_some()))
        .and_then(|i| sig.params.get(i))
    else {
        return false;
    };
    matches!(
        param,
        Param::Address {
            loan: Loan::View,
            ..
        }
    ) && *cache.entry((f, i)).or_insert_with(|| {
        m.functions[f.index()].body.as_ref().is_some_and(|body| {
            let formal = body.blocks[0].params.get(&body.pools.values).unwrap()[i];
            memory_only(body, formal, false)
        })
    })
}

struct Edit {
    block: usize,
    at: usize,
    call: CallId,
    callee: FuncId,
    signature: SigId,
    result: ValueId,
    dest: AddressId,
    input: AddressId,
    ty: TypeId,
}

fn plan_calls(
    b: &Body,
    m: &Module,
    recipes: &[RecipeRow],
    sig: &Signature,
    private: &[Option<Entry>],
    readers: &mut HashMap<(FuncId, usize), bool>,
) -> Vec<Edit> {
    let rows = &m.types;
    if !b
        .calls
        .iter()
        .any(|c| matches!(c.callee, Callee::Direct(f) if private[f.index()].is_some()))
    {
        return Vec::new();
    }
    if !predecessors(b)[0].is_empty() {
        return Vec::new();
    }
    let p = pointers(b);
    let provenance = provenance(b);
    let n = b.values.len();
    let mut uses = vec![Vec::new(); b.slots.len()];
    for (bi, block) in b.blocks.iter().enumerate() {
        for (offset, inst) in block.insts.get(&b.insts).unwrap().iter().enumerate() {
            let j = block.insts.start as usize + offset;
            if let Inst::StorageDead { slot } | Inst::StorageLive { slot } = *inst {
                uses[slot.index()].push((bi, j, usize::MAX));
            }
            visit_operands(
                b,
                inst,
                |u| {
                    for &s in &provenance[u] {
                        uses[s as usize].push((bi, j, u));
                    }
                },
                |_| {},
            );
        }
        visit_terminator_uses(b, bi, |u| {
            for &s in &provenance[u] {
                uses[s as usize].push((bi, usize::MAX, u));
            }
        });
    }
    // A CallSite is a table row: a no-result call can use the row more than
    // once. Give each specialized instruction its own result definition.
    let mut call_counts = vec![0usize; b.calls.len()];
    for inst in &b.insts {
        if let Inst::Call { call } = *inst {
            call_counts[call.index()] += 1;
        }
    }
    let mut slot_addresses = vec![0usize; b.slots.len()];
    for a in &b.addresses {
        if let AddressBase::Slot(s) = a.base {
            slot_addresses[s.index()] += 1;
        }
    }
    let mut safe_calls = HashMap::new();
    let mut edits = vec![];
    for (bi, block) in b.blocks.iter().enumerate() {
        let range = block.insts;
        let code = range.get(&b.insts).unwrap();
        for offset in (0..code.len().saturating_sub(1)).rev() {
            let Inst::Call { call } = code[offset] else {
                continue;
            };
            let site = &b.calls[call.index()];
            let Callee::Direct(f) = site.callee else {
                continue;
            };
            let Some(Entry {
                function: callee,
                signature,
                candidate: c,
                ..
            }) = private[f.index()]
            else {
                continue;
            };
            let args = site.args.get(&b.pools.args).unwrap();
            let (Arg::Address(dest), Arg::Address(input)) = (args[0], args[1 + c.parameter]) else {
                continue;
            };
            let Inst::Pointer { result, address } = code[offset + 1] else {
                continue;
            };
            if address != dest {
                continue;
            }
            let to = &b.addresses[dest.index()];
            let AddressBase::Slot(slot) = to.base else {
                continue;
            };
            if to.steps.len != 0
                || slot_addresses[slot.index()] != 1
                || call_counts[call.index()] != 1
            {
                continue;
            }
            let j = range.start as usize + offset;
            let read = uses[slot.index()].iter().all(|&(use_block, at, u)| {
                if at == usize::MAX {
                    return matches!(
                        b.terminators[use_block],
                        Terminator::Jump(_) | Terminator::Branch { .. } | Terminator::Switch { .. }
                    );
                }
                if matches!(
                    b.insts[at],
                    Inst::StorageDead { .. } | Inst::StorageLive { .. }
                ) {
                    return true;
                }
                if use_block == bi && at < j {
                    return false;
                }
                if at == j {
                    return u == n + dest.index();
                }
                if at == j + 1 {
                    return true;
                }
                if u == n + dest.index() {
                    return false;
                }
                match b.insts[at] {
                    Inst::Pointer { .. }
                    | Inst::Address { .. }
                    | Inst::Case { .. }
                    | Inst::Read {
                        mode: ReadMode::Bits,
                        ..
                    } => true,
                    Inst::Copy { from, to, .. } => u == n + from.index() && to != from,
                    Inst::Call { call } => {
                        safe_calls
                            .get(&(call, u))
                            .is_some_and(|&consumer: &FuncId| may_lend_to(f, consumer, private))
                            || reads_argument(m, readers, b, call, u)
                    }
                    _ => false,
                }
            });
            if !read {
                continue;
            }
            let unique = args
                .iter()
                .filter(|&&arg| arg == Arg::Address(input))
                .count()
                == 1;
            let single_block = uses[slot.index()]
                .iter()
                .all(|&(ub, at, name)| name == usize::MAX || (ub == bi && at != usize::MAX));
            let frozen = match root(b, &p, input) {
                Some(AddressBase::Value(v)) => {
                    let params = b.blocks[0].params.get(&b.pools.values).unwrap();
                    let formal = params[usize::from(sig.dest.is_some())..]
                        .iter()
                        .zip(&sig.params)
                        .find_map(|(&param, formal)| (param == v).then_some(formal));
                    let Some(&Param::Address {
                        loan,
                        place: PlaceTy::Declared(source),
                    }) = formal
                    else {
                        continue;
                    };
                    let last_read = uses[slot.index()]
                        .iter()
                        .filter(|&&(ub, at, name)| {
                            ub == bi && at != usize::MAX && name != usize::MAX
                        })
                        .map(|&(_, at, _)| at)
                        .max()
                        .unwrap_or(j);
                    let projection = Candidate {
                        ty: c.source,
                        source,
                        ..c
                    };
                    (single_block || bi == 0)
                        && (loan == Loan::View
                            || single_block && read_window(b, &p, j + 1, last_read + 1))
                        && displacement(b, rows, recipes, &p, projection, v, input).is_some()
                }
                Some(AddressBase::Slot(s)) => {
                    single_block
                        && unique
                        && s != slot
                        && b.slots[s.index()] == PlaceTy::Declared(c.source)
                        && return_slots::whole_base(b, &p, input) == Some(AddressBase::Slot(s))
                        && fresh_local(b, &uses[s.index()], bi, j, input, f, private)
                }
                _ => false,
            };
            if frozen {
                if unique {
                    safe_calls.insert((call, n + input.index()), f);
                }
                edits.push(Edit {
                    block: bi,
                    at: offset,
                    call,
                    callee,
                    signature,
                    result,
                    dest,
                    input,
                    ty: c.ty,
                });
            }
        }
    }
    edits
}

fn apply_calls(b: &mut Body, edits: Vec<Edit>) {
    // Give both possible homes explicit pointer definitions and a block-parameter
    // join. Frame coloring, failure cleanup and LLVM lifetime markers all follow
    // those ordinary edges. A pointer returned opaquely by the callee would hide
    // the continued use of the source slot from them.
    let mut blocks: Vec<Vec<(Inst, Option<Anchor>)>> = b
        .blocks
        .iter()
        .map(|block| {
            block
                .insts
                .get(&b.insts)
                .unwrap()
                .iter()
                .cloned()
                .zip(
                    b.inst_anchors[block.insts.start as usize
                        ..(block.insts.start + block.insts.len) as usize]
                        .iter()
                        .copied(),
                )
                .collect()
        })
        .collect();
    for Edit {
        block: bi,
        at,
        call,
        callee,
        signature,
        result,
        dest,
        input,
        ty,
    } in edits
    {
        let offset = value(b, OFFSET);
        let sentinel = value(b, OFFSET);
        let materialized = value(b, Ty::Scalar(Scalar::Bool));
        let local = value(b, Ty::Ptr);
        let lent = value(b, Ty::Ptr);
        let site = &mut b.calls[call.index()];
        site.callee = Callee::Direct(callee);
        site.signature = signature;
        site.results = PoolRange::push(&mut b.pools.values, [offset]);
        let suffix = blocks[bi].split_off(at + 2);
        let (_, anchor) = blocks[bi].pop().unwrap();
        blocks[bi].extend([
            (
                Inst::Pointer {
                    result: local,
                    address: dest,
                },
                anchor,
            ),
            (
                Inst::Const {
                    result: sentinel,
                    bits: MATERIALIZED,
                },
                anchor,
            ),
            (
                Inst::Compare {
                    result: materialized,
                    op: CompareOp::Eq,
                    left: offset,
                    right: sentinel,
                },
                anchor,
            ),
        ]);
        let projected = AddressId(b.addresses.len() as u32);
        b.addresses.push(AddressInfo {
            base: AddressBase::Address(input),
            ty: PlaceTy::Declared(ty),
            steps: PoolRange::push(&mut b.pools.steps, [Step::Byte(offset)]),
        });
        let success = BlockId(b.blocks.len() as u32);
        let next = BlockId(success.0 + 1);
        let mut continuation = b.blocks[bi].clone();
        continuation.params = PoolRange::push(&mut b.pools.values, [result]);
        b.blocks[bi].anchor = anchor;
        b.blocks[bi].decision = false;
        b.blocks.push(Block {
            params: PoolRange::EMPTY,
            insts: PoolRange::EMPTY,
            anchor,
            decision: false,
        });
        b.blocks.push(continuation);
        blocks.push(vec![
            (
                Inst::Address {
                    address: projected,
                    fail: None,
                },
                anchor,
            ),
            (
                Inst::Pointer {
                    result: lent,
                    address: projected,
                },
                anchor,
            ),
        ]);
        blocks.push(suffix);
        let mut edge = |target, argument: Option<ValueId>| {
            let id = EdgeId(b.edges.len() as u32);
            b.edges.push(Edge {
                target,
                args: PoolRange::push(&mut b.pools.values, argument),
                cold: false,
            });
            id
        };
        let choose = Terminator::Branch {
            condition: materialized,
            yes: edge(next, Some(local)),
            no: edge(success, None),
        };
        let old = std::mem::replace(&mut b.terminators[bi], choose);
        b.terminators.push(Terminator::Jump(edge(next, Some(lent))));
        b.terminators.push(old);
    }
    b.insts.clear();
    b.inst_anchors.clear();
    for (block, code) in b.blocks.iter_mut().zip(blocks) {
        block.insts = PoolRange::new(b.insts.len() as u32, code.len() as u32);
        for (i, anchor) in code {
            b.insts.push(i);
            b.inst_anchors.push(anchor);
        }
    }
}
