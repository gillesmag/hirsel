//! A D function (W3): an ordinary function over wasm32 linear memory.
//!
//! Values and addresses live in entry allocas that LLVM promotes. An address is
//! an `i64` byte offset checked as W9 says, once per run of constant-offset
//! accesses: a failed test stops the invocation (status 2) and every frame
//! returns. Steps are
//! batched as native batches them, over a local window (W8, `window.rs`).
//! A callee's failure comes back in `hirsel_invocation.failed`, its stop in
//! `hirsel_invocation.status`, both tested after each call.

mod address;
mod control;
#[path = "frame.rs"]
mod frame;
mod runtime;
mod scalars;
mod simd;
mod window;
use simd::{HIGH_HALF, out_slots, wide};

pub(super) use frame::{ENTRY_STRIDE, Plan};

use super::close::Unit;
use super::*;
use hirsel_core_layout::{Encoding, FieldTy, TypeRef, compute_rt};

/// The result slots past the first a call passes (W3.2).
pub(super) const OUTS: [&str; 16] = [
    "o1", "o2", "o3", "o4", "o5", "o6", "o7", "o8", "o9", "o10", "o11", "o12", "o13", "o14", "o15",
    "o16",
];
const STOP_ADDRESS: Label = Label::plain("stop_address");
const STOP_NULL: Label = Label::plain("stop_null");
const STOPPED: Label = Label::plain("stopped");
const PROPAGATE: Label = Label::plain("propagate");

/// A value's size in wasm32 memory.
pub(super) fn wsize(t: Ty) -> u64 {
    match t {
        Ty::Ptr(_) => PHYSICAL.pointer_bytes(),
        t => size(t),
    }
}

pub(super) fn inherits(module: &Module, f: FuncId) -> bool {
    let function = &module.functions[f.index()];
    hirsel_core_ir::source::inherits_site(&module.instances[function.instance.index()])
}

/// The LLVM signature of D function `f`: its entry block's parameters (`dest`
/// first), a pointer per out slot, then the site word when `site`
/// ([`Plan::takes_site`]; W3.1, W3.2, W3.5).
pub(super) fn signature(module: &Module, f: FuncId, site: bool) -> FnSig {
    let function = &module.functions[f.index()];
    let body = function.body.as_ref().unwrap();
    let sig = &module.signatures[function.signature.index()];
    let mut params: Vec<Type> = body.blocks[0]
        .params
        .get(&body.pools.values)
        .unwrap()
        .iter()
        .map(|p| ty(body.values[p.index()]))
        .collect();
    params.extend(std::iter::repeat_n(Type::Ptr, out_slots(&sig.results)));
    if site {
        params.push(Type::I64);
    }
    let result = sig
        .results
        .first()
        .map_or(Type::Void, |&t| wide(t).unwrap_or(ty(t)));
    FnSig::plain(result, params)
}

pub(super) fn rt_type(v: compute_rt::Value) -> Type {
    match v {
        compute_rt::Value::I32 => Type::I32,
        compute_rt::Value::I64 => Type::I64,
        compute_rt::Value::F32 => Type::Float,
        compute_rt::Value::F64 => Type::Double,
        compute_rt::Value::V128 => Type::Vector(4, Box::new(Type::I32)),
    }
}

/// The signature of runtime entry `name` (R4).
pub(super) fn rt_signature(name: &str) -> FnSig {
    let entry = compute_rt::ENTRIES
        .iter()
        .find(|e| e.function.name == name)
        .unwrap_or_else(|| panic!("{name} is no runtime entry"));
    let f = entry.function;
    FnSig::plain(
        f.results.first().map_or(Type::Void, |&v| rt_type(v)),
        f.params.iter().map(|&v| rt_type(v)),
    )
}

/// The shared emission state of a D function or the closing unit.
pub(super) struct Code<'s> {
    pub sink: &'s mut dyn Sink,
    pub unit: &'s mut Unit,
    pub next: usize,
}

impl Code<'_> {
    pub fn counter(&mut self) -> usize {
        self.next += 1;
        self.next
    }
    pub fn block(&mut self, label: Label) {
        self.sink.block(label);
    }
    /// `v`, of type `from`, as `to`: integers zero-extend or truncate, pointers
    /// pass through their address, floats through their bits.
    pub fn coerce(&mut self, v: &Value, from: &Type, to: &Type) -> Value {
        if from == to {
            return v.clone();
        }
        match (from, to) {
            (Type::Ptr, Type::Int(_)) => self.cast(Cast::PtrToInt, from, v, to),
            (Type::Int(_), Type::Ptr) => self.cast(Cast::IntToPtr, from, v, to),
            (Type::Int(a), Type::Int(b)) if a < b => self.cast(Cast::ZExt, from, v, to),
            (Type::Int(_), Type::Int(_)) => self.cast(Cast::Trunc, from, v, to),
            (Type::Float, Type::Int(32)) | (Type::Double, Type::Int(64)) => {
                self.cast(Cast::Bitcast, from, v, to)
            }
            (Type::Float, Type::Int(_)) => {
                let bits = self.cast(Cast::Bitcast, from, v, &Type::I32);
                self.coerce(&bits, &Type::I32, to)
            }
            (Type::Int(32), Type::Float) | (Type::Int(64), Type::Double) => {
                self.cast(Cast::Bitcast, from, v, to)
            }
            (Type::Int(_), Type::Float) => {
                let bits = self.coerce(v, from, &Type::I32);
                self.cast(Cast::Bitcast, &Type::I32, &bits, to)
            }
            (Type::Int(_), Type::Double) => {
                let bits = self.coerce(v, from, &Type::I64);
                self.cast(Cast::Bitcast, &Type::I64, &bits, to)
            }
            (Type::Double, Type::Int(_)) => {
                let bits = self.cast(Cast::Bitcast, from, v, &Type::I64);
                self.coerce(&bits, &Type::I64, to)
            }
            _ => unreachable!("no coercion from {from} to {to}"),
        }
    }
    /// Calls runtime entry `name` with `args`, each coerced to its parameter.
    pub fn rt(&mut self, name: &str, args: &[(Value, Type)]) -> Option<Value> {
        let sig = rt_signature(name);
        let values: Vec<Value> = args
            .iter()
            .zip(&sig.params)
            .map(|((v, t), p)| self.coerce(v, t, &p.ty))
            .collect();
        assert_eq!(values.len(), sig.params.len(), "{name} arguments");
        self.call_named(name, sig, &values)
    }
    pub fn call_named(&mut self, name: &str, sig: FnSig, values: &[Value]) -> Option<Value> {
        let callee = Value::global(name.to_owned());
        let attrs = CallAttrs::default();
        let op = Operation::Call(&sig, &callee, values, &attrs);
        let result = if sig.result.is_void() {
            self.effect(op);
            None
        } else {
            Some(self.emit(op))
        };
        self.unit.declared.entry(name.to_owned()).or_insert(sig);
        result
    }
    /// The address of word `offset` of `hirsel_invocation`.
    pub fn invocation(&mut self, offset: u64) -> Value {
        let base = Value::global(compute_rt::INVOCATION);
        self.offset(&base, offset as i128)
    }
    /// `x`, of type `t`, as a frame cell's contents (W4.1): a packet as itself,
    /// anything else as a word.
    pub fn cell_in(&mut self, x: &Value, t: &Type) -> (Value, Type) {
        match t {
            Type::Vector(..) => (x.clone(), t.clone()),
            _ => (self.coerce(x, t, &Type::I64), Type::I64),
        }
    }
    pub fn cell_store(&mut self, (x, t): &(Value, Type), p: &Value) {
        let align = if matches!(t, Type::Vector(..)) { 16 } else { 8 };
        self.store(t, x, p, align);
    }
    /// The cell at `p` as a value of type `t`.
    pub fn cell_load(&mut self, t: &Type, p: &Value) -> Value {
        if matches!(t, Type::Vector(..)) {
            return self.load(t, p, 16);
        }
        let word = self.load(&Type::I64, p, 8);
        self.coerce(&word, &Type::I64, t)
    }
    /// A 256-bit result from its returned low half and the high half a call
    /// wrote to [`HIGH_HALF`] (W3.2).
    pub fn join_halves(&mut self, half: &Type, low: &Value) -> Value {
        let Type::Vector(lanes, _) = *half else {
            unreachable!("W3.2 selects vector halves")
        };
        let upper = self.load(half, &HIGH_HALF.into(), 16);
        let both: Vec<i32> = (0..2 * lanes as i32).collect();
        self.emit(Operation::Shuffle(half, low, &upper, &both))
    }
    /// The invocation's `result[i]`, which runtime entries fill past their first result.
    pub fn result_word(&mut self, i: u64) -> Value {
        let p = self.invocation(compute_rt::INVOCATION_RESULT + 8 * i);
        self.load(&Type::I64, &p, 8)
    }
}

impl Build for Code<'_> {
    fn emit(&mut self, op: Operation<'_>) -> Value {
        let result = Local::Temp(self.counter());
        self.sink.instruction(Some(result), op, None);
        result.into()
    }
    fn effect(&mut self, op: Operation<'_>) {
        self.sink.instruction(None, op, None);
    }
    fn load_with(&mut self, t: &Type, p: &Value, m: &Memory) -> Value {
        self.emit(Operation::Load(t, p, m))
    }
    fn store_with(&mut self, t: &Type, v: &Value, p: &Value, m: &Memory) {
        self.effect(Operation::Store(t, v, p, m));
    }
    fn intrinsic(&mut self, name: &str, result: Type, args: &[CArg]) -> Value {
        let sig = FnSig::new(result, args.iter().map(|(p, _)| p.clone()).collect());
        let values: Vec<_> = args.iter().map(|(_, v)| v.clone()).collect();
        self.call_named(name, sig, &values).unwrap_or(Value::Poison)
    }
}

struct Dfn<'a, 's> {
    input: &'a Input<'a>,
    plan: &'a Plan,
    /// An F function's frame; `None` in a D function.
    frame: Option<frame::FrameLayout>,
    /// The index of the instruction being lowered.
    at: usize,
    sites: &'a BTreeMap<(u32, u32), u64>,
    f: FuncId,
    body: &'a Body,
    code: Code<'s>,
    /// The site of the instruction being lowered (W3.5).
    site: Value,
    inherits: bool,
    result: Type,
    /// The entry block's parameter count: the out pointers follow.
    params: usize,
    /// W9: the bounds tests the body's runs cover.
    runs: address::Runs,
    /// W8: the step window.
    window: window::Window,
    /// Which `address` bases are compared with null (FAIL-15 `Null`).
    null_guard: hirsel_core_ir::null_guard::NullGuard,
}

impl Build for Dfn<'_, '_> {
    fn emit(&mut self, op: Operation<'_>) -> Value {
        self.code.emit(op)
    }
    /// Every way out of the body writes the window back (W8.4).
    fn effect(&mut self, op: Operation<'_>) {
        if matches!(op, Operation::Return(_) | Operation::Unreachable) {
            self.flush_steps();
        }
        self.code.effect(op)
    }
    fn load_with(&mut self, t: &Type, p: &Value, m: &Memory) -> Value {
        self.code.load_with(t, p, m)
    }
    fn store_with(&mut self, t: &Type, v: &Value, p: &Value, m: &Memory) {
        self.code.store_with(t, v, p, m)
    }
    fn intrinsic(&mut self, name: &str, result: Type, args: &[CArg]) -> Value {
        self.code.intrinsic(name, result, args)
    }
}

pub(super) fn function(
    input: &Input<'_>,
    plan: &Plan,
    sites: &BTreeMap<(u32, u32), u64>,
    f: FuncId,
    sink: &mut dyn Sink,
    unit: &mut Unit,
) -> Lower<()> {
    let module = input.module;
    let function = &module.functions[f.index()];
    let body = function.body.as_ref().unwrap();
    let sig = &module.signatures[function.signature.index()];
    if sig.results.len() > OUTS.len() + 1 {
        return refuse(format!(
            "{} has {} results",
            module.render_instance(function.instance),
            sig.results.len()
        ));
    }
    let step = plan.is_f(f);
    let site = plan.takes_site(module, f);
    let inherits = inherits(module, f);
    let params = body.blocks[0].params.get(&body.pools.values).unwrap().len();
    let (fname, llvm, locals) = if step {
        let sig = FnSig::plain(Type::Void, [Type::I64]);
        (plan.step_entry(f), sig, vec![Local::Param(0)])
    } else {
        let mut locals: Vec<Local> = (0..params + out_slots(&sig.results))
            .map(Local::Param)
            .collect();
        if site {
            locals.push(Local::CALLER_SITE);
        }
        (plan.name(f), signature(module, f, site), locals)
    };
    // A function another object names is hidden; the rest stay internal (P4).
    let attrs = FnAttrs {
        linkage: plan.linkage(f),
        nounwind: true,
        ..FnAttrs::default()
    };
    sink.begin_function(&fname, &llvm, &locals, &attrs);
    let mut d = Dfn {
        input,
        plan,
        frame: None,
        at: 0,
        sites,
        f,
        body,
        code: Code {
            sink,
            unit,
            next: 0,
        },
        site: int(0),
        inherits,
        result: llvm.result.clone(),
        params,
        runs: address::Runs::default(),
        window: window::Window::default(),
        null_guard: hirsel_core_ir::null_guard::NullGuard::new(module, body, sig),
    };
    let lowered = if step {
        d.layout().map(|layout| d.frame = Some(layout))
    } else {
        Ok(())
    };
    // A refused body is never ended: its exits may be unplaced, and the unit
    // it was begun in is dropped with the refusal.
    lowered
        .and_then(|()| d.lower())
        .map_err(|e| located(module, f, e))?;
    d.code.sink.end_function();
    if plan.thunked(module, f) {
        frame::thunk(input, plan, f, d.code.sink, d.code.unit);
    }
    Ok(())
}

/// A refusal in `f`, naming it.
fn located(module: &Module, f: FuncId, e: Lowering) -> Lowering {
    Lowering(format!(
        "{}: {}",
        module.render_instance(module.functions[f.index()].instance),
        e.0
    ))
}

/// The frame strides of the live F functions, summed: what `activations[]`
/// holds of them (W4.7). The closing unit reads it from the module, since
/// the frames are laid out in other objects (P5). Every F entry is checked
/// against `stack_bytes`, so a stack below the largest stride is refused.
pub(super) fn frame_bytes(input: &Input<'_>, plan: &Plan, live: &BTreeSet<FuncId>) -> Lower<u64> {
    let module = input.module;
    let mut sink = sink::TextSink::default();
    let mut unit = Unit::default();
    let sites = BTreeMap::new();
    let (mut bytes, mut minimum) = (0, 0);
    for &f in live.iter().filter(|&&f| plan.is_f(f)) {
        let function = &module.functions[f.index()];
        let d = Dfn {
            input,
            plan,
            frame: None,
            at: 0,
            sites: &sites,
            f,
            body: function.body.as_ref().unwrap(),
            code: Code {
                sink: &mut sink,
                unit: &mut unit,
                next: 0,
            },
            site: int(0),
            inherits: false,
            result: Type::Void,
            params: 0,
            runs: address::Runs::default(),
            window: window::Window::default(),
            null_guard: Default::default(),
        };
        let stride = d.layout().map_err(|e| located(module, f, e))?.stride;
        minimum = minimum.max(stride);
        bytes += stride;
    }
    let stack = input.profile.stack_bytes;
    if u64::from(stack) < minimum {
        return refuse(format!(
            "compute.stack_bytes: {stack} bytes are below the minimum of {minimum} bytes for one activation frame"
        ));
    }
    Ok(bytes)
}

impl Dfn<'_, '_> {
    fn module(&self) -> &Module {
        self.input.module
    }
    fn mem(&self) -> u64 {
        self.input.profile.memory_bytes
    }
    fn label(&mut self, name: &'static str) -> Label {
        let n = self.code.counter();
        Label::new(name, n)
    }
    fn block(&mut self, label: Label) {
        self.code.block(label);
    }
    fn site_of(&self, anchor: Option<Anchor>) -> Value {
        if let Some(anchor) = anchor
            && !self.module().items[anchor.item.index()].package_is("core", "1")
        {
            return int(self.sites[&(anchor.item.0, anchor.start)]);
        }
        if self.inherits {
            Local::CALLER_SITE.into()
        } else {
            int(0)
        }
    }
    fn typed(&mut self, v: ValueId) -> (Value, Type) {
        (self.numeric(v), ty(self.vty(v)))
    }
    /// Puts `x`, of type `from`, in `v`, coerced to `v`'s type.
    fn put_as(&mut self, v: ValueId, x: &Value, from: &Type) {
        let to = ty(self.vty(v));
        let x = self.code.coerce(x, from, &to);
        self.put(v, &x);
    }
    fn addr(&mut self, a: AddressId) -> Value {
        self.load(&Type::I64, &Local::Address(a.index()).into(), 0)
    }
    /// Calls runtime entry `name`, with the window in the account around an
    /// entry that can spend steps (W8.4).
    fn rt(&mut self, name: &str, args: &[(Value, Type)]) -> Option<Value> {
        let spends = Self::spends(name);
        if spends {
            self.flush_steps();
        }
        let r = self.code.rt(name, args);
        if spends {
            self.reload_steps();
        }
        r
    }

    fn lower(&mut self) -> Lower<()> {
        let body = self.body;
        // Entry: one home per value, address, slot and frame charge, and one
        // result slot per out result of a call made here.
        for (i, &t) in body.values.iter().enumerate() {
            let align = if matches!(t, Ty::Vector(_)) { 16 } else { 8 };
            self.code.sink.alloca(Local::Value(i), &ty(t), align);
        }
        for i in 0..body.addresses.len() {
            self.code.sink.alloca(Local::Address(i), &Type::I64, 8);
        }
        let outs = body
            .calls
            .iter()
            .map(|c| c.results.len as usize)
            .max()
            .unwrap_or(0)
            .saturating_sub(1)
            .min(OUTS.len());
        for name in &OUTS[..outs] {
            self.code
                .sink
                .alloca(Local::Named(name), &Type::bytes(32), 16);
        }
        if body.calls.iter().any(|c| {
            let results = c.results.get(&body.pools.values).unwrap();
            results
                .first()
                .is_some_and(|&v| wide(body.values[v.index()]).is_some())
        }) {
            self.code.sink.alloca(HIGH_HALF, &Type::bytes(16), 16);
        }
        self.open_window();
        if self.frame.is_some() {
            self.step_prologue();
        } else {
            self.entry()?;
        }
        self.runs = self.runs();

        let (regions, groups) = self.batch();
        for (bi, groups) in groups.iter().enumerate() {
            self.block(Label::block(bi));
            if let Some((number, region)) = regions.iter().enumerate().find(|(_, r)| r.header == bi)
            {
                self.region_dispatch(region, number);
            }
            self.block_body(bi, groups)?;
        }
        for (number, region) in regions.iter().enumerate() {
            self.region_copy(region, number)?;
        }

        if self.frame.is_some() {
            self.step_exits();
            return Ok(());
        }
        // The shared exits. A stopped invocation returns through every frame.
        self.block(STOP_ADDRESS);
        self.rt("hirsel_rt_stop_address", &[]);
        self.br(STOPPED);
        self.block(STOP_NULL);
        self.rt("hirsel_rt_stop_null", &[]);
        self.br(STOPPED);
        self.block(STOPPED);
        self.return_zero();
        self.block(PROPAGATE);
        let failed = self.code.invocation(compute_rt::INVOCATION_FAILED);
        self.store(&Type::I32, &int(1), &failed, 4);
        self.return_zero();
        Ok(())
    }

    fn return_zero(&mut self) {
        let result = self.result.clone();
        if result.is_void() {
            self.effect(Operation::Return(None));
        } else {
            self.effect(Operation::Return(Some((&result, &Value::Zero))));
        }
    }

    /// Continues at `fail`, or leaves the function failing.
    fn propagate_to(&mut self, fail: Option<BlockId>) {
        match fail {
            Some(b) => self.br(Label::block(b.0)),
            None => self.br(PROPAGATE),
        }
    }
    /// On `flag` (i1), records `cause` at the current site when given, then fails.
    fn branch_failure(&mut self, flag: &Value, fail: Option<BlockId>, cause: Option<u8>) {
        let ok = self.label("ok");
        match (cause, fail) {
            (None, Some(fail)) => self.cond(flag, Label::block(fail.0), ok),
            (None, None) => self.cond(flag, PROPAGATE, ok),
            (Some(cause), _) => {
                let bad = self.label("bad");
                self.cond(flag, bad, ok);
                self.block(bad);
                self.cause(cause);
                self.propagate_to(fail);
            }
        }
        self.block(ok);
    }
    fn cause(&mut self, kind: u8) {
        let site = self.site.clone();
        self.rt(
            "hirsel_rt_cause",
            &[(int(kind), Type::I32), (site, Type::I64)],
        );
    }
    /// Returns when the invocation has stopped (status 2 or above).
    fn stop_test(&mut self) {
        let p = self.code.invocation(compute_rt::INVOCATION_STATUS);
        let status = self.load(&Type::I32, &p, 4);
        let stopped = self.cmp(
            Predicate::Uge,
            &Type::I32,
            &status,
            &int(compute_rt::STATUS_ADDRESS),
        );
        let ok = self.label("go");
        self.cond(&stopped, STOPPED, ok);
        self.block(ok);
    }

    fn literal(&self, v: ValueId, bits: u64) -> Value {
        let t = self.vty(v);
        if t.is_float() {
            Value::Bitcast {
                from: bits_ty(t),
                bits,
                to: ty(t),
            }
        } else if matches!(t, Ty::Ptr(_)) {
            Value::IntToPtr(bits)
        } else {
            int(bits)
        }
    }

    fn inst(&mut self, inst: &Inst) -> Lower<()> {
        if self.scalar_inst(inst)? {
            return Ok(());
        }
        let body = self.body;
        match *inst {
            Inst::StorageLive { slot } => self.zero_slot(slot)?,
            Inst::StorageDead { .. }
            | Inst::BuiltinUse { .. }
            | Inst::LoopIteration
            | Inst::Mark { .. }
            | Inst::Unmark { .. }
            | Inst::Prefetch { .. } => {}
            // A D function's depth is bounded by W2.3; the engine stack holds it.
            Inst::StackCheck { fail } => {
                if self.frame.is_some() {
                    self.stack_check(fail);
                }
            }
            Inst::Const { result, bits } => {
                let x = self.literal(result, bits);
                self.put(result, &x);
            }
            Inst::UpdateMask {
                result,
                mask,
                field,
                initialized,
            } => {
                let (m, t) = self.typed(mask);
                let Some(bit) = 1u64.checked_shl(field) else {
                    return Err(Lowering("mask field exceeds its width".into()));
                };
                let x = if initialized {
                    self.bin(Binary::Or, &t, &m, &int(bit))
                } else {
                    self.bin(Binary::And, &t, &m, &int(!bit as i64))
                };
                self.put(result, &x);
            }
            Inst::Step { fail } => self.step(fail),
            Inst::Pointer { result, address } => {
                let p = self.addr(address);
                self.put_as(result, &p, &Type::I64);
            }
            Inst::ReadStatic { result, data } => {
                let p = Value::global(self.code.unit.data(data));
                self.put_as(result, &p, &Type::Ptr);
            }
            Inst::Address { address, fail } => self.address(address, fail)?,
            Inst::Read {
                result,
                address,
                mode,
            } => {
                let t = self.vty(result);
                let p = self.addr(address);
                let at = self.reach(&p, wsize(t));
                let x = match mode {
                    ReadMode::DescriptorCode | ReadMode::PackEntry => {
                        let code = self.load(&Type::I32, &at, 1);
                        self.cast(Cast::IntToPtr, &Type::I32, &code, &Type::Ptr)
                    }
                    ReadMode::Bits | ReadMode::Take => self.load(&ty(t), &at, 1),
                };
                self.put(result, &x);
            }
            Inst::Store { address, value } => {
                let t = self.vty(value);
                let p = self.addr(address);
                let x = self.numeric(value);
                let at = self.reach(&p, wsize(t));
                self.store(&ty(t), &x, &at, 1);
            }
            Inst::Copy { to, from, bytes } | Inst::Move { to, from, bytes } => {
                let n = self.word(bytes);
                let to = self.addr(to);
                let from = self.addr(from);
                let to = self.checked_span(&to, &n);
                let from = self.checked_span(&from, &n);
                let n = self.cast(Cast::Trunc, &Type::I64, &n, &Type::I32);
                self.intrinsic(
                    "llvm.memmove.p0.p0.i32",
                    Type::Void,
                    &[ptr(to), ptr(from), arg(Type::I32, n), arg(Type::I1, FALSE)],
                );
            }
            Inst::LayoutConst { result, ref query } => {
                let n = query.physical(PHYSICAL, &self.module().types, self.input.recipes);
                self.put_as(result, &int(n), &Type::I64);
            }
            Inst::CompactWidth { result, word, .. } => {
                let (x, t) = self.typed(word);
                self.put_as(result, &x, &t);
            }
            Inst::Case { address, .. } | Inst::SetCase { address, .. } => {
                let PlaceTy::Declared(t) = body.addresses[address.index()].ty else {
                    return Err(Lowering("case of scalar".into()));
                };
                let Layout::Fixed(fixed) = &self.input.recipes[t.index()].layout else {
                    return refuse("the case of a compact value");
                };
                let tag = fixed.tag.ok_or_else(|| Lowering("missing tag".into()))?;
                let base = self.addr(address);
                let p = self.offset_word(&base, tag.offset);
                let wt = Type::Int(8 * tag.width as u32);
                match *inst {
                    Inst::Case { result, .. } => {
                        let word = self.load_at(&wt, &p, tag.width);
                        let word = self.code.coerce(&word, &wt, &Type::I64);
                        let case = match tag.encoding {
                            Encoding::Direct => word,
                            Encoding::Niche {
                                dataful,
                                first,
                                last,
                                start,
                            } => {
                                let rel = self.bin(Binary::Sub, &Type::I64, &word, &int(start));
                                let rel = if tag.width < 8 {
                                    let narrow = self.cast(Cast::Trunc, &Type::I64, &rel, &wt);
                                    self.zext(&wt, &narrow, &Type::I64)
                                } else {
                                    rel
                                };
                                let inside =
                                    self.cmp(Predicate::Ule, &Type::I64, &rel, &int(last - first));
                                let case = self.bin(Binary::Add, &Type::I64, &rel, &int(first));
                                self.select(&Type::I64, &inside, &case, &int(dataful))
                            }
                        };
                        self.put_as(result, &case, &Type::I64);
                    }
                    Inst::SetCase { case, .. } => {
                        if let Some(w) = hirsel_core_layout::case_word(&tag, case) {
                            let w = self.code.coerce(&int(w), &Type::I64, &wt);
                            self.store_at(&wt, &w, &p, tag.width);
                        }
                    }
                    _ => unreachable!("variant tags admitted to compute are explicit or niche"),
                }
            }
            Inst::Alloc { .. } => self.alloc(inst)?,
            Inst::PromoteFrame { carrier } => {
                if let Some(FieldTy::Seq(item)) = hirsel_core_ir::sequence_edge(
                    &self.module().types,
                    body.addresses[carrier.index()].ty,
                ) {
                    let stride = PHYSICAL
                        .held_size(&self.module().types, self.input.recipes, Repr::Own, item)
                        .0;
                    let c = self.addr(carrier);
                    self.rt(
                        "hirsel_rt_promote_frame",
                        &[(c, Type::I64), (int(stride), Type::I64)],
                    );
                    self.stop_test();
                }
            }
            Inst::Free { block, .. } => {
                let b = self.typed(block);
                self.rt("hirsel_rt_free_value", &[b]);
            }
            Inst::FrameAdmit {
                storage,
                admitted,
                available,
                charge,
                overflow,
                replace,
            } => {
                let slot = self.charge_slot(storage);
                let charge = self.typed(charge);
                let overflow = self.flag(overflow);
                let r = self
                    .rt(
                        "hirsel_rt_frame_admit",
                        &[slot, charge, overflow, (int(u8::from(replace)), Type::I32)],
                    )
                    .unwrap();
                self.put_as(admitted, &r, &Type::I32);
                let room = self.code.result_word(0);
                self.put_as(available, &room, &Type::I64);
            }
            Inst::FrameActive { storage, result } => {
                let (slot, _) = self.charge_slot(storage);
                let p = self.offset(&slot, compute_rt::FRAME_CHARGE_ACTIVE as i128);
                let active = self.load(&Type::I32, &p, 4);
                self.put_as(result, &active, &Type::I32);
            }
            Inst::FrameRefund { storage } => {
                let slot = self.charge_slot(storage);
                self.rt("hirsel_rt_frame_refund", &[slot]);
            }
            Inst::Grow {
                result,
                available,
                carrier,
                charge,
                overflow,
                align,
                capacity,
                moved,
                ..
            } => {
                let form = hirsel_core_ir::sequence_edge(
                    &self.module().types,
                    self.body.addresses[carrier.index()].ty,
                )
                .expect("wf: grow of a sequence carrier")
                .clone();
                let c = self.addr(carrier);
                let charge = self.typed(charge);
                let overflow = self.flag(overflow);
                let size = self.storage_bytes(&form, capacity);
                let capacity = self.typed(capacity);
                let moved = self.typed(moved);
                let r = self
                    .rt(
                        "hirsel_rt_grow",
                        &[
                            (c, Type::I64),
                            charge,
                            overflow,
                            size,
                            (int(align), Type::I32),
                            capacity,
                            moved,
                        ],
                    )
                    .unwrap();
                self.put_as(result, &r, &Type::I32);
                let room = self.code.result_word(0);
                self.put_as(available, &room, &Type::I64);
                self.stop_test();
            }
            Inst::LimitEnter {
                admitted,
                available,
                bytes,
            } => {
                let bytes = self.typed(bytes);
                let r = self.rt("hirsel_rt_enter_bytes", &[bytes]).unwrap();
                self.put_as(admitted, &r, &Type::I32);
                let room = self.code.result_word(0);
                self.put_as(available, &room, &Type::I64);
                self.stop_test();
            }
            Inst::LimitExit => {
                self.rt("hirsel_rt_leave_bytes", &[]);
            }
            Inst::RegionOpen { result } => {
                let r = self.rt("hirsel_rt_region_open", &[]).unwrap();
                self.put_as(result, &r, &Type::I32);
                self.stop_test();
            }
            Inst::RegionClose { region } => {
                let r = self.typed(region);
                self.rt("hirsel_rt_region_close", &[r]);
            }
            Inst::Trim {
                block,
                previous,
                charge,
                ..
            } => {
                let block = self.typed(block);
                let previous = self.typed(previous);
                let charge = self.typed(charge);
                self.rt("hirsel_rt_region_trim", &[block, previous, charge]);
            }
            Inst::Share { node, .. } => {
                let n = self.pointer(node);
                let c = self.load_at(&Type::I64, &n, 8);
                let c = self.bin(Binary::Add, &Type::I64, &c, &int(1));
                self.store_at(&Type::I64, &c, &n, 8);
            }
            Inst::TryUnwrap { result, node, .. } => {
                let n = self.pointer(node);
                let c = self.load_at(&Type::I64, &n, 8);
                let one = self.cmp(Predicate::Eq, &Type::I64, &c, &int(1));
                let one = self.zext(&Type::I1, &one, &Type::I8);
                self.put_as(result, &one, &Type::I8);
            }
            Inst::Drop { .. } | Inst::Release { .. }
                if self.plan.classes.hook_drops.contains(&(self.f, self.at)) =>
            {
                self.hook_drop(inst)
            }
            // W6.1: a typed drop or release is one call into the worklist,
            // which can stop and, past a hook, fail.
            Inst::Drop { address, ty, fail } => {
                if needs_drop(self.module(), self.input.recipes, ty) {
                    let at = self.addr(address);
                    let site = self.site.clone();
                    self.rt(
                        "hirsel_rt_drop",
                        &[(at, Type::I64), (int(ty.0), Type::I32), (site, Type::I64)],
                    );
                    self.stop_test();
                    if !self.input.failures.drop_is_mechanical(ty) {
                        let p = self.code.invocation(compute_rt::INVOCATION_FAILED);
                        let failed = self.load(&Type::I32, &p, 4);
                        let flag = self.cmp(Predicate::Ne, &Type::I32, &failed, &int(0));
                        self.branch_failure(&flag, fail, None);
                    }
                }
            }
            Inst::Release { node, ty, .. } if needs_drop(self.module(), self.input.recipes, ty) => {
                let n = self.pointer(node);
                let site = self.site.clone();
                self.rt(
                    "hirsel_rt_release",
                    &[(n, Type::I64), (int(ty.0), Type::I32), (site, Type::I64)],
                );
                self.stop_test();
            }
            // A node whose payload needs no drop is freed in place.
            Inst::Release { node, .. } => {
                let n = self.pointer(node);
                let (live, done) = (self.label("live"), self.label("released"));
                let null = self.cmp(Predicate::Eq, &Type::I64, &n, &int(0));
                self.cond(&null, done, live);
                self.block(live);
                let c = self.load_at(&Type::I64, &n, 8);
                let c = self.bin(Binary::Sub, &Type::I64, &c, &int(1));
                self.store_at(&Type::I64, &c, &n, 8);
                let last = self.cmp(Predicate::Eq, &Type::I64, &c, &int(0));
                let free = self.label("free");
                self.cond(&last, free, done);
                self.block(free);
                self.rt("hirsel_rt_free_value", &[(n, Type::I64)]);
                self.br(done);
                self.block(done);
            }
            Inst::Call { call } => {
                let call = &body.calls[call.index()];
                let args = call.args.get(&body.pools.args).unwrap();
                let results = call.results.get(&body.pools.values).unwrap();
                match call.callee {
                    Callee::Direct(g) if self.plan.is_f(g) => {
                        let resume = Value::global(self.plan.step_entry(g));
                        let resume = self.cast(Cast::PtrToInt, &Type::Ptr, &resume, &Type::I32);
                        self.call_by_transfer(&resume, call.callee, args, results, call.fail);
                    }
                    Callee::Direct(g) => self.direct(g, args, results, call.fail)?,
                    Callee::Runtime(op) => self.runtime(op, args, results, call.fail)?,
                    Callee::Indirect(code) => self.indirect(code, call, args, results)?,
                    Callee::Closure(addr) => self.closure_call(addr, call, args, results)?,
                    Callee::PackExport(_) => {
                        return Err(Lowering("a pack export call in compute".into()));
                    }
                }
            }
            Inst::Closure { to, code, env } => {
                let p = self.addr(to);
                let code_val = self.numeric(code);
                let env_val = self.numeric(env);
                self.store_at(&Type::Ptr, &code_val, &p, 4);
                let env_at = self.offset_word(&p, compute_rt::OWN_FN_ENV);
                self.store_at(&Type::Ptr, &env_val, &env_at, 4);
            }
            Inst::Carrier { to, kind } => {
                let dst = self.addr(to);
                let (data, len, cap) = match kind {
                    CarrierKind::Empty => {
                        let zst = match carrier_edge(
                            &self.module().types,
                            self.body.addresses[to.index()].ty,
                        ) {
                            Some(FieldTy::Seq(e)) => {
                                PHYSICAL
                                    .held_size(
                                        &self.module().types,
                                        self.input.recipes,
                                        Repr::Own,
                                        e,
                                    )
                                    .0
                                    == 0
                            }
                            _ => false,
                        };
                        (int(0), int(0), int(if zst { u64::MAX } else { 0 }))
                    }
                    CarrierKind::Block {
                        block,
                        len,
                        capacity,
                    } => (self.pointer(block), self.word(len), self.word(capacity)),
                    CarrierKind::Slice { from, lo, hi } => {
                        let fp = self.addr(from);
                        let lo = self.word(lo);
                        let hi = self.word(hi);
                        let stride = match carrier_edge(
                            &self.module().types,
                            self.body.addresses[to.index()].ty,
                        ) {
                            Some(FieldTy::Seq(e)) => {
                                PHYSICAL
                                    .held_size(
                                        &self.module().types,
                                        self.input.recipes,
                                        Repr::Own,
                                        e,
                                    )
                                    .0
                            }
                            _ => 0,
                        };
                        let len = self.bin(Binary::Sub, &Type::I64, &hi, &lo);
                        let off = self.bin(Binary::Mul, &Type::I64, &lo, &int(stride));
                        let data = if carrier_edge(
                            &self.module().types,
                            self.body.addresses[from.index()].ty,
                        )
                        .is_some()
                        {
                            let src_data_32 = self.load_at(&Type::I32, &fp, 4);
                            let src_data = self.zext(&Type::I32, &src_data_32, &Type::I64);
                            let is_null = self.cmp(Predicate::Eq, &Type::I64, &src_data, &int(0));
                            let shifted = self.bin(Binary::Add, &Type::I64, &src_data, &off);
                            self.select(&Type::I64, &is_null, &int(0), &shifted)
                        } else {
                            self.bin(Binary::Add, &Type::I64, &fp, &off)
                        };
                        (data, len.clone(), len)
                    }
                    CarrierKind::Column { from, field } => {
                        let fp = self.addr(from);
                        let src_data_32 = self.load_at(&Type::I32, &fp, 4);
                        let src_data = self.zext(&Type::I32, &src_data_32, &Type::I64);
                        let len_at = self.offset_word(&fp, 8);
                        let cap_at = self.offset_word(&fp, 16);
                        let src_len = self.load_at(&Type::I64, &len_at, 8);
                        let src_cap = self.load_at(&Type::I64, &cap_at, 8);
                        let mut off = int(0);
                        let strides: Vec<u64> = if let Some(FieldTy::Columns(row)) =
                            carrier_edge(&self.module().types, self.body.addresses[from.index()].ty)
                        {
                            hirsel_core_layout::columns(&self.module().types, row)
                                .into_iter()
                                .take(field as usize)
                                .map(|col| {
                                    PHYSICAL
                                        .held_size(
                                            &self.module().types,
                                            self.input.recipes,
                                            Repr::Own,
                                            &col,
                                        )
                                        .0
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        for stride in strides {
                            let bytes = self.bin(Binary::Mul, &Type::I64, &src_cap, &int(stride));
                            let rounded = self.bin(Binary::Add, &Type::I64, &bytes, &int(7));
                            let rounded = self.bin(Binary::And, &Type::I64, &rounded, &int(!7u64));
                            off = self.bin(Binary::Add, &Type::I64, &off, &rounded);
                        }
                        let is_null = self.cmp(Predicate::Eq, &Type::I64, &src_data, &int(0));
                        let shifted = self.bin(Binary::Add, &Type::I64, &src_data, &off);
                        let data = self.select(&Type::I64, &is_null, &int(0), &shifted);
                        (data, src_len.clone(), src_len)
                    }
                    CarrierKind::Static { data, len } => {
                        let p = Value::global(self.code.unit.data(data));
                        let p = self.code.coerce(&p, &Type::Ptr, &Type::I64);
                        (p, int(len), int(0))
                    }
                    CarrierKind::StaticComputed { data } => {
                        let p = Value::global(self.code.unit.data(data));
                        let base = self.code.coerce(&p, &Type::Ptr, &Type::I64);
                        let len = self.load_at(&Type::I64, &base, 8);
                        let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                        let payload = self.offset_word(&base, 8);
                        let data = self.select(&Type::I64, &empty, &int(0), &payload);
                        (data, len, int(0))
                    }
                    CarrierKind::DescriptorIdentity { descriptor } => {
                        let d = self.pointer(descriptor);
                        let len_at = self.offset_word(&d, 8);
                        let len = self.load_at(&Type::I64, &len_at, 8);
                        let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                        let payload = self.offset_word(&d, 24);
                        let data = self.select(&Type::I64, &empty, &int(0), &payload);
                        (data, len, int(0))
                    }
                    CarrierKind::DescriptorRevision { descriptor } => {
                        let d = self.pointer(descriptor);
                        let rel_at = self.offset_word(&d, 16);
                        let rel = self.load_at(&Type::I64, &rel_at, 8);
                        let rev = self.bin(Binary::Add, &Type::I64, &d, &rel);
                        let len = self.load_at(&Type::I64, &rev, 8);
                        let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                        let payload = self.offset_word(&rev, 8);
                        let data = self.select(&Type::I64, &empty, &int(0), &payload);
                        (data, len, int(0))
                    }
                    CarrierKind::Frame {
                        storage,
                        len,
                        capacity,
                    } => (self.addr(storage), self.word(len), self.word(capacity)),
                };
                let data_32 = self.cast(Cast::Trunc, &Type::I64, &data, &Type::I32);
                self.store_at(&Type::I32, &data_32, &dst, 4);
                let len_at = self.offset_word(&dst, 8);
                self.store_at(&Type::I64, &len, &len_at, 8);
                let cap_at = self.offset_word(&dst, 16);
                self.store_at(&Type::I64, &cap, &cap_at, 8);
            }
            Inst::FunctionRef { .. } | Inst::DescriptorRef { .. } => self.code_ref(inst)?,
            Inst::Simd { .. }
            | Inst::SimdTernary { .. }
            | Inst::SimdShuffle { .. }
            | Inst::SimdExtract { .. }
            | Inst::PutLanes { .. } => self.packet(inst)?,
            _ => return refuse(format!("{inst:?}")),
        }
        Ok(())
    }
}
