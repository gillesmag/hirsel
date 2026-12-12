//! The flat engine (COMPTIME-DIRECTION 3.2, E3): a body's checked IR lowered,
//! on its function's first call, to one linear array of operations per body,
//! run by a dispatch loop over the activation's dense value registers.
//!
//! It is the same IR, not a second meaning of it. An operation is either one the
//! loop runs itself, with its operands resolved at lowering, or `Generic`, which
//! hands the instruction to the tree walker's `inst` over the same registers,
//! places and frame state. Block entry, edges, failure edges, raises, the
//! executed-instruction count, steps, charges, the activation bound and failure
//! sites are the tree walker's. It is what a pure run, and so a constant's
//! initializer, runs on by default; the tree walker stays as its differential
//! oracle (`samples_behave_as_derived_by_hand` and the corpus).
//!
//! What lowering resolves:
//! - An address's steps. What a step's place holds ([`At`]) follows from its
//!   base's alone, so only pointer arithmetic, a `deref`'s load and an element's
//!   bounds check are left to run. An address whose steps do not type, where the
//!   tree walker's `address` stops the run, keeps `address`.
//! - An integer `Binary` or `Compare` runs on u64 or i64; a `Binary` of another
//!   type keeps the tree walker's i128 arithmetic.
//! - A call's argument and result registers.
//! - Terminators are operations, the last of their block's; a `Compare` whose
//!   result a block's `Branch` tests is fused into it.
//!
//! A constant is not an operation: a frame's registers start with every
//! constant's (a value is defined once, wf), and the operation after it counts
//! its instruction.
//!
//! The executed-instruction count is charged by run: on entry to a block, the
//! block's terminator and its instructions up to and including its first call
//! or generic instruction; after each of those returns, the instructions up to
//! the next. A run is what the tree walker charges unless an operation in it
//! stops. In that case the unused suffix is refunded. When the remaining
//! budget cannot cover a run, dispatch checks each operation against its
//! suffix before touching its operands. Calls and drops save the caller's pc
//! until the callee or finalizer returns.
use super::*;
use crate::pure::Pure;

/// One body lowered.
pub(super) struct Lowered {
    /// Every block's operations, block after block, its terminator last.
    ops: Vec<Op>,
    vectors: bool,
    /// By operation, the instructions after it to the end of its run: what is
    /// given back when it stops.
    rest: Vec<u32>,
    /// The registers a frame starts with: each constant's, and 0.
    init: Vec<u64>,
    /// By block, its first operation and what its entry charges.
    blocks: Vec<(u32, u32)>,
    edges: Vec<Edge>,
    /// Edge moves as (destination, source) value registers.
    moves: Vec<(u32, u32)>,
    /// By address, what its place holds when it is resolved.
    ats: Vec<At>,
    /// The resolved addresses with pieces: each one's base and its pieces' range
    /// in `pieces`.
    addresses: Vec<(Base, (u32, u32))>,
    pieces: Vec<Piece>,
    calls: Vec<Call>,
    /// The calls' arguments.
    args: Vec<Source>,
    /// The calls' and returns' result registers.
    results: Vec<u32>,
    /// Block 0's parameter registers.
    params: Vec<u32>,
    /// By slot, its size (`place_size`).
    sizes: Vec<u64>,
    slot_bytes: u64,
    /// The body's value, address and slot counts, which [`lower::verify`] proved
    /// every register, place and slot index of the operations below.
    counts: Counts,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Counts {
    values: usize,
    addresses: usize,
    slots: usize,
}

/// An edge's target block's first operation and entry charge, its moves' range
/// in `moves`, and whether a destination is also a source, so the moves go
/// through a buffer.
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

/// One run-time piece of an address, after its base, in step order.
#[derive(Clone, Copy)]
enum Piece {
    /// The base pointer is compared with null ([`NullGuard`]): `Null` if it is.
    ///
    /// [`NullGuard`]: hirsel_core_ir::null_guard::NullGuard
    Guard,
    /// Field, case field and seq word offsets, summed.
    Offset(u64),
    /// The pointer stored at the place, `Null` if it is null; a counted node's
    /// payload is 8 bytes on.
    Deref { counted: bool },
    /// An inline array element: `Bounds` unless the index is below `len`.
    Element { index: u32, len: u64, stride: u64 },
    /// `index` units of `size` bytes further on (`Index`, and `Byte` at 1).
    Scaled { index: u32, size: u64 },
}

/// How an address is resolved.
#[derive(Clone, Copy)]
enum Resolution {
    Slot(u32),
    Value(u32),
    /// `offset` bytes into another address's place.
    Field(u32, u64),
    /// An index into `Lowered::addresses`.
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
    /// The word this argument passes, from the caller's registers and places.
    #[inline(always)]
    fn of(self, vals: &[u64], places: &[(u64, At)]) -> u64 {
        match self {
            Source::Value(v) => get(vals, v),
            Source::Place(a) => get(places, a).0,
        }
    }
}

/// An operation. One that can stop, or reads the site, carries `at`, the
/// instruction it runs. One that ends a run carries `then`, what the next run
/// charges.
#[derive(Clone, Copy)]
enum Op {
    /// The tree walker's instruction `at`.
    Generic {
        at: u32,
        then: u32,
    },
    /// `call` indexes `Lowered::calls`.
    Call {
        at: u32,
        call: u32,
        then: u32,
    },
    Step {
        at: u32,
    },
    /// A `Binary` over integers of `width` bits.
    Int {
        at: u32,
        result: u32,
        op: BinaryOp,
        signed: bool,
        width: u8,
        left: u32,
        right: u32,
    },
    /// A `Binary` over another non-float type, on the tree walker's arithmetic.
    Wide {
        at: u32,
        result: u32,
        op: BinaryOp,
        ty: Scalar,
        left: u32,
        right: u32,
    },
    /// A `Compare` of non-floats. A signed one compares its operands shifted
    /// left by `shift` as i64, which orders them as their values do.
    Compare {
        result: u32,
        op: CompareOp,
        signed: bool,
        shift: u8,
        left: u32,
        right: u32,
    },
    /// An address that is a slot.
    Slot {
        address: u32,
        slot: u32,
    },
    /// An address that is a pointer value.
    Value {
        address: u32,
        value: u32,
    },
    /// An address `offset` bytes into another's place.
    Field {
        address: u32,
        place: u32,
        offset: u64,
    },
    /// An address with pieces; `resolved` indexes `Lowered::addresses`.
    Address {
        at: u32,
        address: u32,
        resolved: u32,
    },
    /// An address left to the tree walker's `address`.
    Unresolved {
        at: u32,
        address: u32,
    },
    /// A `Read` of an `n`-byte scalar.
    Read {
        result: u32,
        address: u32,
        n: u8,
    },
    /// A `Read` of a descriptor's code word: the place's address plus the word.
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
        /// The flag's register, or `NO_FLAG`.
        flag: u32,
        operand: u32,
        mode: ConvertMode,
        from: Option<Scalar>,
        to: Option<Scalar>,
    },
    /// A `Store` of a scalar or pointer (`None` = 8-byte pointer).
    Store {
        address: u32,
        value: u32,
        ty: Option<Scalar>,
    },
    /// `StorageLive` of a slot of `size` bytes.
    Live {
        slot: u32,
        size: u64,
    },
    Dead {
        slot: u32,
    },
    /// `jump`; `edge` indexes `Lowered::edges`, as do the branches' edges.
    Jump {
        edge: u32,
    },
    Branch {
        condition: u32,
        yes: u32,
        no: u32,
    },
    /// A `Compare` and the `Branch` that tests its result, which is written too.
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
    /// `return` of the registers `results` ranges over in `Lowered::results`.
    Return {
        results: (u32, u32),
    },
    /// Block `block`'s `switch`, `raise`, `propagate` or `unreachable`.
    Exit {
        block: u32,
    },
}

const NO_FLAG: u32 = u32::MAX;

// The dispatch loop reads one operation per instruction: a wider one costs every
// instruction (round 2's `Option<u32>` flag made it 32 bytes, crc +5%).
const _: () = assert!(std::mem::size_of::<Op>() <= 24);

impl Op {
    /// The instruction a stop is at; only operations that can stop are asked.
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

/// The register `i` of `regs`.
#[inline(always)]
fn get<T: Copy>(regs: &[T], i: u32) -> T {
    debug_assert!((i as usize) < regs.len(), "register {i} of {}", regs.len());
    // SAFETY: every register, place and slot index an operation, edge, call,
    // piece or return names is below its body's count (`lower::verify`, run on
    // each lowered body), and `push_activation` asserts its register, place and
    // slot files are those counts long before it runs an operation.
    unsafe { *regs.get_unchecked(i as usize) }
}

/// Write register `i` of `regs`.
#[inline(always)]
fn set<T>(regs: &mut [T], i: u32, x: T) {
    debug_assert!((i as usize) < regs.len(), "register {i} of {}", regs.len());
    // SAFETY: as `get`'s: `lower::verify` proved `i` below the count `push_activation`
    // asserted `regs`' length equals.
    unsafe { *regs.get_unchecked_mut(i as usize) = x }
}

/// Lowered bodies shared by runs of the same prepared module.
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

/// An operation's stop or the activation's end.
enum Flow {
    Stop(Stop),
    Done(X<()>),
}

impl<'m> Machine<'m, Pure<'m>> {
    /// Charge `n` executed instructions.
    #[inline(always)]
    fn charge(&mut self, n: u32) {
        let n = u64::from(n);
        if self.instructions >= n {
            self.instructions -= n;
        } else {
            self.overdraw(n);
        }
    }

    /// A run of `n` instructions, more than are left: it takes them all and
    /// owes the rest. Nothing is owed when a run starts, since every operation
    /// that ends one settles what its run owes first.
    #[cold]
    #[inline(never)]
    fn overdraw(&mut self, n: u64) {
        debug_assert_eq!(self.owed, 0);
        self.owed = n - self.instructions;
        self.instructions = 0;
    }

    /// `Op::Store` of `x`.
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

    /// `inst`'s `StorageLive` of a slot of `size` bytes at `p`, or with none its
    /// `StorageDead`.
    #[inline(never)]
    fn storage(&mut self, p: u64, size: Option<u64>) {
        let blk = &mut self.mem[split(p).0];
        blk.bytes.clear();
        blk.live = size.is_some();
        if let Some(size) = size {
            blk.bytes.resize(size as usize, 0);
        }
    }

    /// The pointer of resolved address `r`, as `address` computes it.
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

    /// The operation at `pc` stopped: its run's rest is given back, the cause
    /// recorded at its site, and the run goes on at its failure edge's block,
    /// whose first operation this returns.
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

    /// Block `block`'s terminator when it is not a jump, branch or return: the
    /// first operation of the block it goes on in, or the activation's end.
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

    /// Take edge `edge`: its moves, then its target's entry; the target's first
    /// operation.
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

    // The rest counts decrease within one prepaid run. Only a short payment
    // needs a scan. The ordinary dispatch's slice bound then enforces the
    // instruction budget before even a register or memory write.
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
