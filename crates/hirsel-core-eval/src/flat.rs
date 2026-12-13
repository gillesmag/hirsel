//! Linearized IR interpreter; charges instructions per run and refunds the unused suffix on stop.
use super::*;
use crate::pure::Pure;

pub(super) struct Lowered {
    ops: Vec<Op>,
    vectors: bool,
    rest: Vec<u32>,
    init: Vec<u64>,
    blocks: Vec<(u32, u32)>,
    edges: Vec<Edge>,
    moves: Vec<(u32, u32)>,
    ats: Vec<At>,
    addresses: Vec<(Base, (u32, u32))>,
    pieces: Vec<Piece>,
    calls: Vec<Call>,
    args: Vec<Source>,
    results: Vec<u32>,
    params: Vec<u32>,
    sizes: Vec<u64>,
    slot_bytes: u64,
    counts: Counts,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Counts {
    values: usize,
    addresses: usize,
    slots: usize,
}

struct Edge {
    start: u32,
    charge: u32,
    moves: (u32, u32),
    overlap: bool,
}

#[derive(Clone, Copy)]
enum Base {
    Slot(u32),
    Value(u32),
    Place(u32),
}

#[derive(Clone, Copy)]
enum Piece {
    Guard,
    Offset(u64),
    Deref { counted: bool },
    Element { index: u32, len: u64, stride: u64 },
    Scaled { index: u32, size: u64 },
}

#[derive(Clone, Copy)]
enum Resolution {
    Slot(u32),
    Value(u32),
    Field(u32, u64),
    Pieces(u32),
}

struct Call {
    callee: Callee,
    signature: SigId,
    args: (u32, u32),
    results: (u32, u32),
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Value(u32),
    Place(u32),
}

impl Source {
    #[inline(always)]
    fn of(self, vals: &[u64], places: &[(u64, At)]) -> u64 {
        match self {
            Source::Value(v) => get(vals, v),
            Source::Place(a) => get(places, a).0,
        }
    }
}

#[derive(Clone, Copy)]
enum Op {
    Generic {
        at: u32,
        then: u32,
    },
    Call {
        at: u32,
        call: u32,
        then: u32,
    },
    Step {
        at: u32,
    },
    Int {
        at: u32,
        result: u32,
        op: BinaryOp,
        signed: bool,
        width: u8,
        left: u32,
        right: u32,
    },
    Wide {
        at: u32,
        result: u32,
        op: BinaryOp,
        ty: Scalar,
        left: u32,
        right: u32,
    },
    Compare {
        result: u32,
        op: CompareOp,
        signed: bool,
        shift: u8,
        left: u32,
        right: u32,
    },
    Slot {
        address: u32,
        slot: u32,
    },
    Value {
        address: u32,
        value: u32,
    },
    Field {
        address: u32,
        place: u32,
        offset: u64,
    },
    Address {
        at: u32,
        address: u32,
        resolved: u32,
    },
    Unresolved {
        at: u32,
        address: u32,
    },
    Read {
        result: u32,
        address: u32,
        n: u8,
    },
    ReadCode {
        result: u32,
        address: u32,
        pack: bool,
    },
    Pointer {
        result: u32,
        address: u32,
    },
    Convert {
        result: u32,
        flag: u32,
        operand: u32,
        mode: ConvertMode,
        from: Option<Scalar>,
        to: Option<Scalar>,
    },
    Store {
        address: u32,
        value: u32,
        ty: Option<Scalar>,
    },
    Live {
        slot: u32,
        size: u64,
    },
    Dead {
        slot: u32,
    },
    Jump {
        edge: u32,
    },
    Branch {
        condition: u32,
        yes: u32,
        no: u32,
    },
    CompareBranch {
        op: CompareOp,
        signed: bool,
        shift: u8,
        left: u32,
        right: u32,
        result: u32,
        yes: u32,
        no: u32,
    },
    Return {
        results: (u32, u32),
    },
    Exit {
        block: u32,
    },
}

const NO_FLAG: u32 = u32::MAX;

// Keep Op compact so dispatch stays cache-friendly.
const _: () = assert!(std::mem::size_of::<Op>() <= 24);

impl Op {
    fn at(self) -> u32 {
        match self {
            Op::Generic { at, .. }
            | Op::Call { at, .. }
            | Op::Step { at }
            | Op::Int { at, .. }
            | Op::Wide { at, .. }
            | Op::Address { at, .. }
            | Op::Unresolved { at, .. } => at,
            _ => unreachable!("this operation does not stop"),
        }
    }
}

#[inline(always)]
fn get<T: Copy>(regs: &[T], i: u32) -> T {
    debug_assert!((i as usize) < regs.len(), "register {i} of {}", regs.len());
    // SAFETY: every register, place and slot index an operation, edge, call,
    // piece or return names is below its body's count (`lower::verify`, run on
    // each lowered body), and `push_activation` asserts its register, place and
    // slot files are those counts long before it runs an operation.
    unsafe { *regs.get_unchecked(i as usize) }
}

#[inline(always)]
fn set<T>(regs: &mut [T], i: u32, x: T) {
    debug_assert!((i as usize) < regs.len(), "register {i} of {}", regs.len());
    // SAFETY: as `get`'s: `lower::verify` proved `i` below the count `push_activation`
    // asserted `regs`' length equals.
    unsafe { *regs.get_unchecked_mut(i as usize) = x }
}

pub(super) type Cache = Vec<std::sync::OnceLock<Lowered>>;

pub(super) fn cache(m: &Module) -> Cache {
    m.functions
        .iter()
        .map(|_| std::sync::OnceLock::new())
        .collect()
}

mod compare;
mod lower;
mod workspace;
use compare::{arithmetic, compare};
use lower::int_fast;
use workspace::{Action, Activation, write_results};

enum Flow {
    Stop(Stop),
    Done(X<()>),
}

impl<'m> Machine<'m, Pure<'m>> {
    #[inline(always)]
    fn charge(&mut self, n: u32) {
        let n = u64::from(n);
        if self.instructions >= n {
            self.instructions -= n;
        } else {
            self.overdraw(n);
        }
    }

    #[cold]
    #[inline(never)]
    fn overdraw(&mut self, n: u64) {
        debug_assert_eq!(self.owed, 0);
        self.owed = n - self.instructions;
        self.instructions = 0;
    }

    #[inline(always)]
    fn flat_store(&mut self, places: &[(u64, At)], address: u32, mut x: u64, ty: Option<Scalar>) {
        let ty = ty.map_or(Ty::Ptr(PtRef(0)), Ty::Scalar);
        if ty.is_float() {
            x = self.float_store_word(ty, x);
        }
        let (p, held) = get(places, address);
        let n = bytes_of(ty);
        self.touch(AddressId(address), p, n, true);
        self.store(p, n, x);
        if let At::Word(w, size) = held {
            self.check_carrier(p - w.offset(), size, Some(w));
        }
    }

    #[inline(never)]
    fn storage(&mut self, p: u64, size: Option<u64>) {
        let blk = &mut self.mem[split(p).0];
        blk.bytes.clear();
        blk.live = size.is_some();
        if let Some(size) = size {
            blk.bytes.resize(size as usize, 0);
        }
    }

    fn place_of(
        &self,
        l: &Lowered,
        r: u32,
        slots: &[u64],
        vals: &[u64],
        places: &[(u64, At)],
    ) -> X<u64> {
        let (base, (start, end)) = l.addresses[r as usize];
        let mut p = match base {
            Base::Slot(s) => get(slots, s),
            Base::Value(v) => get(vals, v),
            Base::Place(x) => get(places, x).0,
        };
        for &piece in &l.pieces[start as usize..end as usize] {
            match piece {
                Piece::Guard if p == 0 => return self.null_walk(),
                Piece::Guard => {}
                Piece::Offset(off) => p += off,
                Piece::Deref { counted } => {
                    let target = self.load(p, 8);
                    if target == 0 {
                        return self.null_walk();
                    }
                    p = target + 8 * u64::from(counted);
                }
                Piece::Element { index, len, stride } => {
                    let i = get(vals, index);
                    if i >= len {
                        return Err(Stop::Cause("Bounds"));
                    }
                    p += i * stride;
                }
                Piece::Scaled { index, size } => p += get(vals, index) * size,
            }
        }
        Ok(p)
    }

    #[cold]
    #[inline(never)]
    fn flat_stop(
        &mut self,
        t: &mut Task,
        l: &Lowered,
        b: &Body,
        pc: usize,
        stop: Stop,
    ) -> Option<usize> {
        let at = l.ops[pc].at();
        let rest = u64::from(l.rest[pc]);
        debug_assert!(rest >= self.owed);
        self.instructions += rest - self.owed;
        self.owed = 0;
        t.at.last_mut().unwrap().at = Pos::Inst(at);
        self.stopped(t, stop);
        let fb = b.insts[at as usize].fail(b)?;
        let (start, charge) = l.blocks[fb.index()];
        self.charge(charge);
        Some(start as usize)
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn flat_exit(
        &mut self,
        t: &mut Task,
        l: &Lowered,
        b: &Body,
        block: u32,
        slots: &[u64],
        vals: &mut [u64],
        places: &[(u64, At)],
        vectors: &mut simd::Vectors,
    ) -> Result<usize, X<()>> {
        match &b.terminators[block as usize] {
            Terminator::Switch {
                value,
                arms,
                otherwise,
            } => {
                let x = vals[value.index()];
                let arms = arms.get(&b.pools.arms).unwrap();
                let edge = arms
                    .iter()
                    .find(|a| a.value == x)
                    .map_or(otherwise, |a| &a.edge);
                Ok(self.flat_edge(l, edge.0, vals, vectors, b))
            }
            Terminator::Raise { cause: c, cleanup } => {
                match self.raise(t, b, slots, vals, places, BlockId(block), c, *cleanup) {
                    Ok(c) => {
                        let (start, charge) = l.blocks[c.index()];
                        self.charge(charge);
                        Ok(start as usize)
                    }
                    Err(stop) => Err(Err(stop)),
                }
            }
            Terminator::Propagate => Err(Err(Stop::Chained)),
            Terminator::Unreachable => panic!("an unreachable point was reached"),
            _ => unreachable!("lowered to its own operation"),
        }
    }

    #[inline(always)]
    fn flat_edge(
        &mut self,
        l: &Lowered,
        edge: u32,
        vals: &mut [u64],
        vectors: &mut simd::Vectors,
        b: &Body,
    ) -> usize {
        let e = &l.edges[edge as usize];
        let moves = &l.moves[e.moves.0 as usize..e.moves.1 as usize];
        if moves.is_empty() {
            self.charge(e.charge);
            return e.start as usize;
        }
        if l.vectors {
            self.vector_moves(b, vals, moves, vectors);
        } else if e.overlap {
            let mut words = self.take_words();
            words.extend(moves.iter().map(|&(_, s)| get(vals, s)));
            for (&(d, _), &w) in moves.iter().zip(&words) {
                set(vals, d, w);
            }
            self.words.push(words);
        } else {
            for &(d, s) in moves {
                set(vals, d, get(vals, s));
            }
        }
        self.charge(e.charge);
        e.start as usize
    }

    #[inline(never)]
    fn vector_moves(
        &mut self,
        b: &Body,
        vals: &mut [u64],
        moves: &[(u32, u32)],
        vectors: &mut simd::Vectors,
    ) {
        let mut words = self.take_words();
        for &(_, source) in moves {
            vectors.push(b, vals, ValueId(source), &mut words);
        }
        vectors.unpack_ids(b, vals, moves.iter().map(|&(d, _)| ValueId(d)), &words);
        self.words.push(words);
    }

    // Rest counts decrease within a prepaid run, so slicing enforces the budget before side effects.
    #[cold]
    #[inline(never)]
    fn admitted_prefix<'a>(&self, l: &'a Lowered, start: usize) -> &'a [Op] {
        let count = l.rest[start..]
            .iter()
            .position(|&rest| u64::from(rest) < self.owed)
            .expect("a short instruction run");
        &l.ops[..start + count]
    }

    fn run_ops<const SCOPED: bool>(
        &mut self,
        t: &mut Task,
        frame: &mut Activation<'m>,
    ) -> X<Action<'m>> {
        let l = frame.lowered;
        let b = frame.body;
        let slots = &frame.slots[..];
        let vals = frame.vals.as_mut_slice();
        let places = frame.places.as_mut_slice();
        let vectors = &mut frame.vectors;
        let frame_charges = &mut frame.charges;
        let mut pc = frame.pc;
        let scope = self.host.scope;
        let site = |t: &mut Task, at: u32| t.at.last_mut().unwrap().at = Pos::Inst(at);
        'run: loop {
            let ops = if self.owed == 0 {
                &l.ops[..]
            } else {
                self.admitted_prefix(l, pc)
            };
            loop {
                if SCOPED && let Some(scope) = scope {
                    scope
                        .admit(PureOperation::Instruction(frame.function))
                        .map_err(|_| Stop::Run(PureStop::Enclosing))?;
                }
                let Some(op) = ops.get(pc) else {
                    debug_assert_ne!(self.owed, 0);
                    return Err(Stop::Run(PureStop::Instructions));
                };
                let r = match *op {
                    Op::Int {
                        result,
                        op,
                        signed,
                        width,
                        left,
                        right,
                        ..
                    } => {
                        let (a, c) = (get(vals, left), get(vals, right));
                        match int_fast(op, signed, u32::from(width), a, c) {
                            Some(x) => {
                                set(vals, result, x);
                                pc += 1;
                                continue;
                            }
                            None => Flow::Stop(Stop::Cause(arithmetic(op, c))),
                        }
                    }
                    Op::Wide {
                        result,
                        op,
                        ty,
                        left,
                        right,
                        ..
                    } => {
                        let (a, c) = (get(vals, left), get(vals, right));
                        match int_binary(Ty::Scalar(ty), op, a, c) {
                            Some(x) => {
                                set(vals, result, x);
                                pc += 1;
                                continue;
                            }
                            None => Flow::Stop(Stop::Cause(arithmetic(op, c))),
                        }
                    }
                    Op::Compare {
                        result,
                        op,
                        signed,
                        shift,
                        left,
                        right,
                    } => {
                        let x = compare(op, signed, shift, get(vals, left), get(vals, right));
                        set(vals, result, u64::from(x));
                        pc += 1;
                        continue;
                    }
                    Op::Slot { address, slot } => {
                        set(places, address, (get(slots, slot), l.ats[address as usize]));
                        pc += 1;
                        continue;
                    }
                    Op::Value { address, value } => {
                        set(places, address, (get(vals, value), l.ats[address as usize]));
                        pc += 1;
                        continue;
                    }
                    Op::Field {
                        address,
                        place,
                        offset,
                    } => {
                        let p = get(places, place).0 + offset;
                        set(places, address, (p, l.ats[address as usize]));
                        pc += 1;
                        continue;
                    }
                    Op::Address {
                        address, resolved, ..
                    } => match self.place_of(l, resolved, slots, vals, places) {
                        Ok(p) => {
                            set(places, address, (p, l.ats[address as usize]));
                            pc += 1;
                            continue;
                        }
                        Err(stop) => Flow::Stop(stop),
                    },
                    Op::Unresolved { address, .. } => {
                        match self.address(
                            frame.function,
                            b,
                            slots,
                            vals,
                            places,
                            AddressId(address),
                        ) {
                            Ok(place) => {
                                set(places, address, place);
                                pc += 1;
                                continue;
                            }
                            Err(stop) => Flow::Stop(stop),
                        }
                    }
                    Op::Read { result, address, n } => {
                        let (p, held) = get(places, address);
                        self.touch(AddressId(address), p, n as usize, false);
                        set(vals, result, self.read_scalar(p, n as usize));
                        if let At::Word(w, size) = held {
                            self.check_carrier(p - w.offset(), size, None);
                        }
                        pc += 1;
                        continue;
                    }
                    Op::ReadCode {
                        result,
                        address,
                        pack,
                    } => {
                        let (p, _) = get(places, address);
                        set(vals, result, self.read_code(AddressId(address), p, pack));
                        pc += 1;
                        continue;
                    }
                    Op::Pointer { result, address } => {
                        set(vals, result, get(places, address).0);
                        pc += 1;
                        continue;
                    }
                    Op::Convert {
                        result,
                        flag,
                        operand,
                        mode,
                        from,
                        to,
                    } => {
                        let from = from.map_or(Ty::Ptr(PtRef(0)), Ty::Scalar);
                        let to = to.map_or(Ty::Ptr(PtRef(0)), Ty::Scalar);
                        let (r, fl) = convert(mode, from, to, get(vals, operand));
                        set(vals, result, r);
                        if flag != NO_FLAG {
                            set(vals, flag, fl);
                        }
                        pc += 1;
                        continue;
                    }
                    Op::Store { address, value, ty } => {
                        self.flat_store(places, address, get(vals, value), ty);
                        pc += 1;
                        continue;
                    }
                    Op::Live { slot, size } => {
                        self.storage(get(slots, slot), Some(size));
                        pc += 1;
                        continue;
                    }
                    Op::Dead { slot } => {
                        self.storage(get(slots, slot), None);
                        pc += 1;
                        continue;
                    }
                    Op::Step { at } => {
                        if t.step_bounds.is_empty() && self.host.scope.is_none() {
                            self.steps = self.steps.saturating_add(1);
                            pc += 1;
                            continue;
                        }
                        site(t, at);
                        match self.take_steps(t, 1) {
                            Ok(()) => {
                                pc += 1;
                                continue;
                            }
                            Err(stop) => Flow::Stop(stop),
                        }
                    }
                    Op::Call { at, call, then } => {
                        site(t, at);
                        let c = &l.calls[call as usize];
                        let mut closure_env = None;
                        let target = match c.callee {
                            Callee::Direct(f) => Some(f),
                            Callee::Indirect(v) | Callee::PackExport(v) => {
                                Some(FuncId((get(vals, v.0) - FN_BASE) as u32))
                            }
                            Callee::Closure(addr) => {
                                let p = get(places, addr.0).0;
                                self.touch(addr, p, 16, false);
                                let code = self.read_scalar(p, 8);
                                let env = self.read_scalar(p + 8, 8);
                                closure_env = Some(env);
                                Some(FuncId((code - FN_BASE) as u32))
                            }
                            Callee::Runtime(_) => None,
                        };
                        if let Some(f) = target {
                            self.count_call(match c.callee {
                                Callee::Direct(_) => CallKey::Direct(f),
                                _ => CallKey::Indirect {
                                    signature: c.signature,
                                    callee: f,
                                },
                            });
                            self.host.admit(PureOperation::Enter(f))?;
                            self.reserve_frame(t, f)?;
                            if !self.checks && !l.vectors && closure_env.is_none() {
                                frame.pc = pc;
                                frame.held = self.frozen.len();
                                let sources = &l.args[c.args.0 as usize..c.args.1 as usize];
                                return Ok(Action::Registers(f, sources));
                            }
                        }
                        let mut args = self.take_words();
                        let sources = &l.args[c.args.0 as usize..c.args.1 as usize];
                        if let Some(env) = closure_env {
                            let dest_n =
                                usize::from(self.m.signatures[c.signature.index()].dest.is_some());
                            for &source in &sources[..dest_n] {
                                if l.vectors
                                    && let Source::Value(v) = source
                                {
                                    vectors.push(b, vals, ValueId(v), &mut args);
                                } else {
                                    args.push(source.of(vals, places));
                                }
                            }
                            args.push(env);
                            for &source in &sources[dest_n..] {
                                if l.vectors
                                    && let Source::Value(v) = source
                                {
                                    vectors.push(b, vals, ValueId(v), &mut args);
                                } else {
                                    args.push(source.of(vals, places));
                                }
                            }
                        } else {
                            for &source in sources {
                                if l.vectors
                                    && let Source::Value(v) = source
                                {
                                    vectors.push(b, vals, ValueId(v), &mut args);
                                } else {
                                    args.push(source.of(vals, places));
                                }
                            }
                        }
                        frame.held = self.frozen.len();
                        if self.checks {
                            self.lend(&self.m.signatures[c.signature.index()], &args);
                        }
                        frame.pc = pc;
                        if let Some(f) = target {
                            return Ok(Action::Call(f, args));
                        }
                        let Callee::Runtime(op) = c.callee else {
                            unreachable!()
                        };
                        if let RtOp::SharedRelease { item } = op {
                            let clean = Action::Release(args[0], TypeRef(item.0), true);
                            self.words.push(args);
                            return Ok(clean);
                        }
                        let r = self.rt(t, op, &args);
                        self.frozen.truncate(frame.held);
                        self.words.push(args);
                        match r {
                            Ok(words) => {
                                write_results(l, b, c, vals, vectors, &words);
                                self.charge(then);
                                pc += 1;
                                continue 'run;
                            }
                            Err(stop) => Flow::Stop(stop),
                        }
                    }
                    Op::Generic { at, then } => {
                        site(t, at);
                        let inst = &b.insts[at as usize];
                        let clean = match *inst {
                            Inst::Drop { address, ty, .. } => {
                                let at = places[address.index()].0;
                                Some(Action::Drop(at, TypeRef(ty.0)))
                            }
                            Inst::SeqTruncate { carrier, to, .. } => {
                                Some(Action::Cut(self.truncate(b, vals, places, carrier, to)))
                            }
                            Inst::Release { node, ty, kind } => {
                                self.kind(vals[node.index()], kind);
                                Some(Action::Release(vals[node.index()], TypeRef(ty.0), false))
                            }
                            _ => None,
                        };
                        if let Some(clean) = clean {
                            frame.pc = pc;
                            return Ok(clean);
                        }
                        match self.inst(t, b, slots, vals, vectors, places, frame_charges, inst) {
                            Ok(()) => {
                                self.charge(then);
                                pc += 1;
                                continue 'run;
                            }
                            Err(stop) => Flow::Stop(stop),
                        }
                    }
                    Op::Jump { edge } => {
                        pc = self.flat_edge(l, edge, vals, vectors, b);
                        continue 'run;
                    }
                    Op::Branch { condition, yes, no } => {
                        let edge = if get(vals, condition) != 0 { yes } else { no };
                        pc = self.flat_edge(l, edge, vals, vectors, b);
                        continue 'run;
                    }
                    Op::CompareBranch {
                        op,
                        signed,
                        shift,
                        left,
                        right,
                        result,
                        yes,
                        no,
                    } => {
                        let x = compare(op, signed, shift, get(vals, left), get(vals, right));
                        set(vals, result, u64::from(x));
                        pc = self.flat_edge(l, if x { yes } else { no }, vals, vectors, b);
                        continue 'run;
                    }
                    Op::Return { results } => {
                        assert_eq!(
                            t.limits.len(),
                            frame.depth,
                            "a return left a bound scope open"
                        );
                        assert_eq!(
                            t.reserved.len(),
                            frame.reserved,
                            "a return left an isolate open"
                        );
                        self.results.clear();
                        let results = &l.results[results.0 as usize..results.1 as usize];
                        if l.vectors {
                            for &v in results {
                                vectors.push(b, vals, ValueId(v), &mut self.results);
                            }
                        } else {
                            self.results.extend(results.iter().map(|&v| get(vals, v)));
                        }
                        Flow::Done(Ok(()))
                    }
                    Op::Exit { block } => {
                        match self.flat_exit(t, l, b, block, slots, vals, places, vectors) {
                            Ok(next) => {
                                pc = next;
                                continue 'run;
                            }
                            Err(done) => Flow::Done(done),
                        }
                    }
                };
                match r {
                    Flow::Stop(stop @ Stop::Run(_)) => {
                        self.instructions += u64::from(l.rest[pc]) - self.owed;
                        self.owed = 0;
                        return Err(stop);
                    }
                    Flow::Stop(stop) => match self.flat_stop(t, l, b, pc, stop) {
                        Some(next) => {
                            pc = next;
                            continue 'run;
                        }
                        None => return Err(Stop::Chained),
                    },
                    Flow::Done(done) => return done.map(|()| Action::Return),
                }
            }
        }
    }
}
