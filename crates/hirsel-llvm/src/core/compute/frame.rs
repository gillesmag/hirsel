//! The frame form: F functions as step functions over `activations[]`,
//! code pointers and descriptors, thunks into D functions, and hook drops.
//!
//! A step function `<symbol>.f(i64 frame)` runs from its frame's `pc` until it
//! transfers, returns or stops, and names the frame that runs next in
//! `hirsel_next_frame`: the callee's on a call, the parent's on a return or a
//! failure, none on a stop. Its values live in entry allocas, as in a D
//! function; those live across a transfer are spilled to its frame there and
//! reloaded on resume. Its slots and frame charges live in the frame.
//!
//! A frame is the header, the transfer area, the spills, the slots, then the
//! charges, rounded to `FRAME_ALIGN`; a callee's frame starts where its
//! caller's ends. The transfer area holds one cell per entry parameter, then
//! one per result over them: a word in 8 bytes, a packet in one 16-byte cell
//! per `v128` half, aligned to 16.

use super::*;
mod writer_append;
use hirsel_core_ir::liveness;

const START: Label = Label::plain("start");
const NO_ROOM: Label = Label::plain("no_room");
const FRAME: Local = Local::Named("frame");

/// The entry frame's header and cells; an F entry's frame follows it.
pub(in crate::core::compute) const ENTRY_STRIDE: u64 = (compute_rt::FRAME_HEADER
    + compute_rt::FRAME_CELL * compute_rt::ENTRY_CELLS.len() as u64)
    .next_multiple_of(compute_rt::FRAME_ALIGN);
/// The drop step's transfer: its header and the first item's cells.
const DROP_TRANSFER: u64 =
    compute_rt::FRAME_HEADER + compute_rt::DROP_FRAME_CELLS * compute_rt::FRAME_CELL;
const DROP_CELLS: [u64; compute_rt::DROP_FRAME_CELLS as usize] = [
    compute_rt::FRAME_HEADER + compute_rt::DROP_FRAME_KIND * compute_rt::FRAME_CELL,
    compute_rt::FRAME_HEADER + compute_rt::DROP_FRAME_AUX * compute_rt::FRAME_CELL,
    compute_rt::FRAME_HEADER + compute_rt::DROP_FRAME_AT * compute_rt::FRAME_CELL,
    compute_rt::FRAME_HEADER + compute_rt::DROP_FRAME_INDEX * compute_rt::FRAME_CELL,
    compute_rt::FRAME_HEADER + compute_rt::DROP_FRAME_LIMIT * compute_rt::FRAME_CELL,
];

fn width(t: Ty) -> u64 {
    match t {
        Ty::Vector(v) => v.size(),
        _ => compute_rt::FRAME_CELL,
    }
}

fn place_cell(at: &mut u64, bytes: u64) -> u64 {
    *at = at.next_multiple_of(bytes.min(compute_rt::FRAME_ALIGN));
    let offset = *at;
    *at += bytes;
    offset
}

fn cells(widths: impl IntoIterator<Item = u64>) -> (Vec<u64>, u64) {
    let mut at = compute_rt::FRAME_HEADER;
    let offsets = widths.into_iter().map(|w| place_cell(&mut at, w)).collect();
    (offsets, at)
}

fn transfer_cells(module: &Module, f: FuncId) -> (Vec<u64>, Vec<u64>, u64) {
    let function = &module.functions[f.index()];
    let body = function.body.as_ref().unwrap();
    let sig = &module.signatures[function.signature.index()];
    let entry = body.blocks[0].params.get(&body.pools.values).unwrap();
    let (params, p) = cells(entry.iter().map(|v| width(body.values[v.index()])));
    let (results, r) = cells(sig.results.iter().map(|r| width(r.ty())));
    (params, results, p.max(r))
}

/// Whether `inst` runs the drop worklist, which can run finalizers and hooks
/// and so spend steps: a drop, release or cut of a row that needs one.
pub(super) fn drops(module: &Module, recipes: &[RecipeRow], body: &Body, inst: &Inst) -> bool {
    match *inst {
        Inst::Drop { ty, .. } | Inst::Release { ty, .. } => needs_drop(module, recipes, ty),
        _ => hirsel_core_ir::cut_row(inst).is_some_and(|t| needs_drop(module, recipes, t)),
    }
}

/// The step-neutral functions, native's fixpoint with Wasm32's entries.
/// `hirsel_rt_drop`, `hirsel_rt_release` and F functions are not neutral.
fn neutral(
    module: &Module,
    recipes: &[RecipeRow],
    classes: &classify::Classification,
) -> Vec<bool> {
    let mut neutral = vec![false; module.functions.len()];
    loop {
        let mut changed = false;
        for (i, f) in module.functions.iter().enumerate() {
            if !neutral[i]
                && classes.form(FuncId(i as u32)) != Some(classify::Form::F)
                && f.body.as_ref().is_some_and(|b| {
                    b.insts.iter().all(|inst| {
                        crate::core::steps::neutral_inst(module, b, inst, &neutral)
                            && !drops(module, recipes, b, inst)
                    })
                })
            {
                neutral[i] = true;
                changed = true;
            }
        }
        if !changed {
            return neutral;
        }
    }
}

pub(in crate::core::compute) struct Plan {
    pub classes: classify::Classification,
    /// The most a frame writes past its own end before a transfer: any callee's
    /// header and cells, or the drop step's.
    pub max_transfer: u64,
    pub neutral: Vec<bool>,
    /// Each function's link symbol: its D function's name, and the root of
    /// its step entry's and descriptor's, so no edit elsewhere renames them.
    pub symbols: Vec<String>,
    /// Whether an object other than the function's own partition's names it;
    /// none is until the cut is known.
    pub shared: Vec<bool>,
}

impl Plan {
    pub fn new(module: &Module, recipes: &[RecipeRow]) -> Self {
        let classes = classify::classify(module, g0_options());
        let neutral = neutral(module, recipes, &classes);
        let max_transfer = (0..module.functions.len())
            .map(|i| FuncId(i as u32))
            .filter(|&f| module.functions[f.index()].body.is_some())
            .map(|f| transfer_cells(module, f).2)
            .fold(DROP_TRANSFER, u64::max);
        let symbols = hirsel_core_ir::capture::link_symbols(module);
        Self {
            classes,
            max_transfer,
            neutral,
            shared: vec![false; symbols.len()],
            symbols,
        }
    }
    pub fn name(&self, f: FuncId) -> String {
        self.symbols[f.index()].clone()
    }
    /// The linkage of what `f`'s partition defines for it: hidden when another
    /// object names it, internal otherwise.
    pub fn linkage(&self, f: FuncId) -> Linkage {
        if self.shared[f.index()] {
            Linkage::Hidden
        } else {
            Linkage::Internal
        }
    }
    /// The descriptor of `f`, which the closing unit defines (PROG-9).
    pub fn descriptor(&self, f: FuncId) -> String {
        format!("{}.desc", self.symbols[f.index()])
    }
    pub fn is_f(&self, f: FuncId) -> bool {
        self.classes.form(f) == Some(classify::Form::F)
    }
    pub fn any_f(&self) -> bool {
        self.classes.form.contains(&Some(classify::Form::F))
    }
    /// Whether `f` takes a site word: it inherits its caller's, or its code
    /// pointer is taken and every indirect site passes one.
    pub fn takes_site(&self, module: &Module, f: FuncId) -> bool {
        inherits(module, f)
            || (self.classes.options.site_word == classify::SiteWord::Indirect
                && self.classes.taken.contains(&f))
    }
    fn in_frame_class(&self, module: &Module, f: FuncId) -> bool {
        let sig = module.functions[f.index()].signature;
        !self.classes.direct_site(module, sig)
    }
    /// D functions entered by transfer: a hook, or a frame class's member.
    pub fn thunked(&self, module: &Module, f: FuncId) -> bool {
        !self.is_f(f)
            && (self.classes.hooks.contains(&f)
                || (self.classes.taken.contains(&f) && self.in_frame_class(module, f)))
    }
    /// The step function that enters `f` by transfer: its own, or its thunk.
    pub fn step_entry(&self, f: FuncId) -> String {
        let symbol = &self.symbols[f.index()];
        if self.is_f(f) {
            format!("{symbol}.f")
        } else {
            format!("{symbol}.t")
        }
    }
    pub fn code_name(&self, module: &Module, f: FuncId) -> String {
        if self.is_f(f) || self.in_frame_class(module, f) {
            self.step_entry(f)
        } else {
            self.name(f)
        }
    }
}

pub(super) struct FrameLayout {
    pub stride: u64,
    writer_buffer: u64,
    params: Vec<u64>,
    results: Vec<u64>,
    slots: Vec<u64>,
    charges: Vec<(usize, u64)>,
    spills: BTreeMap<usize, u64>,
    transfers: BTreeMap<usize, (usize, Vec<usize>)>,
}

fn emit_at(sink: &mut dyn Sink, local: Local, base: &Value, offset: u64) {
    sink.instruction(
        Some(local),
        Operation::Gep {
            ty: &Type::I8,
            base,
            index: &int(offset),
            inbounds: true,
        },
        None,
    );
}

impl Dfn<'_, '_> {
    pub(super) fn transfers(&self, i: usize, inst: &Inst) -> bool {
        let classes = &self.plan.classes;
        match *inst {
            Inst::Call { call } => {
                let call = &self.body.calls[call.index()];
                match call.callee {
                    Callee::Direct(g) => self.plan.is_f(g),
                    _ if let Some(sig) = call.indirect_signature(self.module()) => {
                        !classes.direct_site(self.module(), sig)
                    }
                    _ => false,
                }
            }
            Inst::Drop { .. } | Inst::Release { .. } | Inst::SeqTruncate { .. } => {
                classes.hook_drops.contains(&(self.f, i))
            }
            _ => false,
        }
    }

    pub(super) fn layout(&self) -> Lower<FrameLayout> {
        let body = self.body;
        let wanted: BTreeSet<usize> = body
            .insts
            .iter()
            .enumerate()
            .filter(|&(i, inst)| self.transfers(i, inst))
            .map(|(i, _)| i)
            .collect();
        let live = liveness::live_after(body, &wanted);
        let names = body.values.len() + body.addresses.len();
        let (params, results, mut at) = transfer_cells(self.module(), self.f);
        let mut spills = BTreeMap::new();
        let mut transfers = BTreeMap::new();
        for (k, (&i, set)) in live.iter().enumerate() {
            let defined: Vec<usize> = match body.insts[i] {
                Inst::Call { call } => body.calls[call.index()]
                    .results
                    .get(&body.pools.values)
                    .unwrap()
                    .iter()
                    .map(|v| v.index())
                    .collect(),
                _ => Vec::new(),
            };
            let across: Vec<usize> = (0..names)
                .filter(|&n| liveness::has(set, n) && !defined.contains(&n))
                .collect();
            for &n in &across {
                let bytes = body
                    .values
                    .get(n)
                    .map_or(compute_rt::FRAME_CELL, |&t| width(t));
                spills
                    .entry(n)
                    .or_insert_with(|| place_cell(&mut at, bytes));
            }
            transfers.insert(i, (k + 1, across));
        }
        let mut slots = Vec::with_capacity(body.slots.len());
        for &slot in &body.slots {
            let (bytes, align) = self.place(slot)?;
            if align > compute_rt::FRAME_ALIGN {
                return Err(Lowering(format!("a frame slot aligned to {align} bytes")));
            }
            at = at.next_multiple_of(align.max(1));
            slots.push(at);
            at += bytes;
        }
        let mut charges = Vec::new();
        for a in body.frame_obligations() {
            at = at.next_multiple_of(8);
            charges.push((a.index(), at));
            at += compute_rt::FRAME_CHARGE_BYTES;
        }
        let writer_buffer = at.next_multiple_of(8);
        let writer_scratch = self.writer_scratch();
        if writer_scratch != 0 {
            at = writer_buffer + writer_scratch;
        }
        Ok(FrameLayout {
            writer_buffer,
            stride: at.next_multiple_of(compute_rt::FRAME_ALIGN),
            params,
            results,
            slots,
            charges,
            spills,
            transfers,
        })
    }

    fn layout_ref(&self) -> &FrameLayout {
        self.frame.as_ref().unwrap()
    }
    fn stride(&self) -> u64 {
        self.layout_ref().stride
    }
    fn own(&mut self, offset: u64) -> Value {
        let frame: Value = FRAME.into();
        self.offset(&frame, offset as i128)
    }
    fn callee(&mut self, offset: u64) -> Value {
        let stride = self.stride();
        self.own(stride + offset)
    }
    fn set_next(&mut self, frame: &Value) {
        let next = Value::global(compute_rt::NEXT_FRAME);
        self.store(&Type::I32, frame, &next, 4);
    }
    fn next_parent(&mut self) {
        let p = self.own(compute_rt::FRAME_PARENT);
        let parent = self.load(&Type::I32, &p, 4);
        self.set_next(&parent);
    }

    /// The entry: the frame's places, then the resume point its `pc` names.
    /// The start checks that the frame and its next transfer fit, then takes the
    /// parameters from the cells.
    pub(super) fn step_prologue(&mut self) {
        let body = self.body;
        let param: Value = Local::Param(0).into();
        self.code.sink.instruction(
            Some(FRAME),
            Operation::Cast(Cast::IntToPtr, &Type::I64, &param, &Type::Ptr),
            None,
        );
        let frame: Value = FRAME.into();
        let layout = self.layout_ref();
        let (slots, charges) = (layout.slots.clone(), layout.charges.clone());
        let resumes = layout.transfers.len();
        let stride = layout.stride;
        for (i, &off) in slots.iter().enumerate() {
            emit_at(self.code.sink, Local::Slot(i), &frame, off);
        }
        for &(a, off) in &charges {
            emit_at(self.code.sink, Local::FrameCharge(a), &frame, off);
        }
        if self.inherits {
            let p = self.own(compute_rt::FRAME_CALLER_SITE);
            self.code.sink.instruction(
                Some(Local::CALLER_SITE),
                Operation::Load(&Type::I64, &p, &Memory::aligned(8)),
                None,
            );
        }
        let p = self.own(compute_rt::FRAME_PC);
        let pc = self.load(&Type::I32, &p, 4);
        let arms: Vec<(i128, Label)> = (1..=resumes)
            .map(|k| (k as i128, Label::new("resume", k)))
            .collect();
        self.effect(Operation::Switch(&Type::I32, &pc, START, &arms));

        self.block(START);
        let end = self.bin(
            Binary::Add,
            &Type::I64,
            &param,
            &int(stride + self.plan.max_transfer),
        );
        let base = self.cast(
            Cast::PtrToInt,
            &Type::Ptr,
            &Value::global("activations"),
            &Type::I64,
        );
        let size_at = self.offset(&Value::global(compute_rt::PROFILE), 32);
        let size = self.load(&Type::I32, &size_at, 4);
        let size = self.zext(&Type::I32, &size, &Type::I64);
        let limit = self.bin(Binary::Add, &Type::I64, &base, &size);
        let over = self.cmp(Predicate::Ugt, &Type::I64, &end, &limit);
        let go = self.label("room");
        self.cond(&over, NO_ROOM, go);
        self.block(go);
        for &(a, _) in &charges {
            let slot: Value = Local::FrameCharge(a).into();
            let active = self.offset(&slot, compute_rt::FRAME_CHARGE_ACTIVE as i128);
            self.store(&Type::I32, &int(0), &active, 4);
        }
        let entry = body.blocks[0].params.get(&body.pools.values).unwrap();
        let params = self.layout_ref().params.clone();
        for (&v, off) in entry.iter().zip(params) {
            let p = self.own(off);
            self.take_cell(v, &p);
        }
        self.br(Label::block(0));
    }

    pub(super) fn step_exits(&mut self) {
        self.block(NO_ROOM);
        let status = self.code.invocation(compute_rt::INVOCATION_STATUS);
        self.store(&Type::I32, &int(compute_rt::STATUS_ENGINE), &status, 4);
        self.br(STOPPED);
        self.block(STOP_ADDRESS);
        self.rt("hirsel_rt_stop_address", &[]);
        self.br(STOPPED);
        self.block(STOP_NULL);
        self.rt("hirsel_rt_stop_null", &[]);
        self.br(STOPPED);
        self.block(STOPPED);
        self.set_next(&int(0));
        self.effect(Operation::Return(None));
        self.block(PROPAGATE);
        let failed = self.code.invocation(compute_rt::INVOCATION_FAILED);
        self.store(&Type::I32, &int(1), &failed, 4);
        self.next_parent();
        self.effect(Operation::Return(None));
    }

    pub(super) fn step_return(&mut self, values: &[ValueId]) {
        let results = self.layout_ref().results.clone();
        for (&v, off) in values.iter().zip(results) {
            let (x, t) = self.typed(v);
            let x = self.code.cell_in(&x, &t);
            let p = self.own(off);
            self.code.cell_store(&x, &p);
        }
        let failed = self.code.invocation(compute_rt::INVOCATION_FAILED);
        self.store(&Type::I32, &int(0), &failed, 4);
        self.next_parent();
        self.effect(Operation::Return(None));
    }

    fn take_cell(&mut self, v: ValueId, p: &Value) {
        let t = ty(self.vty(v));
        let x = self.code.cell_load(&t, p);
        self.put(v, &x);
    }
    fn spill(&mut self, n: usize) -> (Value, Type) {
        let values = self.body.values.len();
        if n < values {
            let (x, t) = self.typed(ValueId(n as u32));
            self.code.cell_in(&x, &t)
        } else {
            (self.addr(AddressId((n - values) as u32)), Type::I64)
        }
    }
    fn reload(&mut self, n: usize, p: &Value) {
        let values = self.body.values.len();
        if n < values {
            self.take_cell(ValueId(n as u32), p);
        } else {
            let word = self.load(&Type::I64, p, 8);
            let home: Value = Local::Address(n - values).into();
            self.store(&Type::I64, &word, &home, 0);
        }
    }

    /// Writes the callee's header and `cells` past this frame, spills what lives
    /// across, and returns to the loop; the callee's return resumes here.
    fn transfer(&mut self, resume: &Value, cells: &[(Value, Type)], offsets: &[u64]) {
        let (pc, across) = self.layout_ref().transfers[&self.at].clone();
        let stride = self.stride();
        let at = self.callee(compute_rt::FRAME_RESUME);
        self.store(&Type::I32, resume, &at, 4);
        let param: Value = Local::Param(0).into();
        let parent = self.cast(Cast::Trunc, &Type::I64, &param, &Type::I32);
        let at = self.callee(compute_rt::FRAME_PARENT);
        self.store(&Type::I32, &parent, &at, 4);
        let at = self.callee(compute_rt::FRAME_PC);
        self.store(&Type::I32, &int(0), &at, 4);
        let site = self.site.clone();
        let at = self.callee(compute_rt::FRAME_CALLER_SITE);
        self.store(&Type::I64, &site, &at, 8);
        for (x, &off) in cells.iter().zip(offsets) {
            let at = self.callee(off);
            self.code.cell_store(x, &at);
        }
        for &n in &across {
            let x = self.spill(n);
            let off = self.layout_ref().spills[&n];
            let at = self.own(off);
            self.code.cell_store(&x, &at);
        }
        let at = self.own(compute_rt::FRAME_PC);
        self.store(&Type::I32, &int(pc as u64), &at, 4);
        let callee = self.bin(Binary::Add, &Type::I64, &param, &int(stride));
        let callee = self.cast(Cast::Trunc, &Type::I64, &callee, &Type::I32);
        self.set_next(&callee);
        self.effect(Operation::Return(None));

        self.block(Label::new("resume", pc));
        for &n in &across {
            let off = self.layout_ref().spills[&n];
            let at = self.own(off);
            self.reload(n, &at);
        }
        self.stop_test();
    }

    fn failed_test(&mut self, fail: Option<BlockId>) {
        let p = self.code.invocation(compute_rt::INVOCATION_FAILED);
        let failed = self.load(&Type::I32, &p, 4);
        let flag = self.cmp(Predicate::Ne, &Type::I32, &failed, &int(0));
        self.branch_failure(&flag, fail, None);
    }

    fn cell_args(&mut self, args: &[Arg]) -> (Vec<(Value, Type)>, Vec<u64>) {
        let mut widths = Vec::with_capacity(args.len());
        let mut values = Vec::with_capacity(args.len());
        for &a in args {
            widths.push(match a {
                Arg::Value(v) => width(self.vty(v)),
                Arg::Address(_) => compute_rt::FRAME_CELL,
            });
            let (x, t) = self.arg(a);
            values.push(self.code.cell_in(&x, &t));
        }
        (values, cells(widths).0)
    }
    fn cell_results(&mut self, results: &[ValueId]) {
        let (offsets, _) = cells(results.iter().map(|&v| width(self.vty(v))));
        for (&v, off) in results.iter().zip(offsets) {
            let at = self.callee(off);
            self.take_cell(v, &at);
        }
    }

    pub(super) fn call_by_transfer(
        &mut self,
        resume: &Value,
        callee: Callee,
        args: &[Arg],
        results: &[ValueId],
        fail: Option<BlockId>,
    ) {
        let (cells, offsets) = self.cell_args(args);
        self.transfer(resume, &cells, &offsets);
        if !self.input.failures.call_is_infallible(callee) {
            self.failed_test(fail);
        }
        self.cell_results(results);
    }

    pub(super) fn indirect(
        &mut self,
        code: ValueId,
        call: &CallSite,
        args: &[Arg],
        results: &[ValueId],
    ) -> Lower<()> {
        let (pointer, pt) = self.typed(code);
        self.indirect_with(pointer, pt, None, call, args, results)
    }

    pub(super) fn closure_call(
        &mut self,
        addr: AddressId,
        call: &CallSite,
        args: &[Arg],
        results: &[ValueId],
    ) -> Lower<()> {
        let p = self.addr(addr);
        let code = self.load_at(&Type::I32, &p, 4);
        let env_at = self.offset_word(&p, compute_rt::OWN_FN_ENV);
        let env = self.load_at(&Type::I32, &env_at, 4);
        self.indirect_with(code, Type::I32, Some(env), call, args, results)
    }

    fn indirect_with(
        &mut self,
        pointer: Value,
        pt: Type,
        closure_env: Option<Value>,
        call: &CallSite,
        args: &[Arg],
        results: &[ValueId],
    ) -> Lower<()> {
        let module = self.input.module;
        let sig_ir = &module.signatures[call.signature.index()];
        let dest_n = usize::from(sig_ir.dest.is_some());
        if !self.plan.classes.direct_site(module, call.signature) {
            if self.frame.is_none() {
                return Err(Lowering("a frame-class call in a D function".into()));
            }
            let resume = self.code.coerce(&pointer, &pt, &Type::I32);
            if let Some(env) = closure_env {
                let mut widths = Vec::with_capacity(args.len() + 1);
                let mut cells_in = Vec::with_capacity(args.len() + 1);
                for &a in &args[..dest_n] {
                    widths.push(match a {
                        Arg::Value(v) => width(self.vty(v)),
                        Arg::Address(_) => compute_rt::FRAME_CELL,
                    });
                    let (x, t) = self.arg(a);
                    cells_in.push(self.code.cell_in(&x, &t));
                }
                widths.push(compute_rt::FRAME_CELL);
                cells_in.push(self.code.cell_in(&env, &Type::I32));
                for &a in &args[dest_n..] {
                    widths.push(match a {
                        Arg::Value(v) => width(self.vty(v)),
                        Arg::Address(_) => compute_rt::FRAME_CELL,
                    });
                    let (x, t) = self.arg(a);
                    cells_in.push(self.code.cell_in(&x, &t));
                }
                let offsets = cells(widths).0;
                self.transfer(&resume, &cells_in, &offsets);
                if !self.input.failures.call_is_infallible(call.callee) {
                    self.failed_test(call.fail);
                }
                self.cell_results(results);
            } else {
                self.call_by_transfer(&resume, call.callee, args, results, call.fail);
            }
            return Ok(());
        }
        let sig = site_signature(module, call.signature);
        let mut values = Vec::with_capacity(sig.params.len());
        let mut param_idx = 0usize;
        if let Some(env) = closure_env {
            for &a in &args[..dest_n] {
                let (x, t) = self.arg(a);
                let want = sig.params[param_idx].ty.clone();
                values.push(self.code.coerce(&x, &t, &want));
                param_idx += 1;
            }
            let want = sig.params[param_idx].ty.clone();
            values.push(self.code.coerce(&env, &Type::I32, &want));
            param_idx += 1;
            for &a in &args[dest_n..] {
                let (x, t) = self.arg(a);
                let want = sig.params[param_idx].ty.clone();
                values.push(self.code.coerce(&x, &t, &want));
                param_idx += 1;
            }
        } else {
            for (k, &a) in args.iter().enumerate() {
                let (x, t) = self.arg(a);
                let want = sig.params[k].ty.clone();
                values.push(self.code.coerce(&x, &t, &want));
            }
        }
        for name in OUTS.iter().take(results.len().saturating_sub(1)) {
            values.push(Local::Named(name).into());
        }
        let high = results.first().and_then(|&v| wide(self.vty(v)));
        if high.is_some() {
            values.push(HIGH_HALF.into());
        }
        if self.plan.classes.options.site_word == classify::SiteWord::Indirect {
            values.push(self.site.clone());
        }
        let callee = self.code.coerce(&pointer, &pt, &Type::Ptr);
        let attrs = CallAttrs::default();
        let op = Operation::Call(&sig, &callee, &values, &attrs);
        self.flush_steps();
        let r = if sig.result.is_void() {
            self.effect(op);
            None
        } else {
            Some(self.emit(op))
        };
        self.reload_steps();
        self.stop_test();
        self.failed_test(call.fail);
        for (k, &v) in results.iter().enumerate() {
            let x = if k == 0 {
                let low = r.clone().unwrap();
                match &high {
                    Some(half) => self.code.join_halves(half, &low),
                    None => low,
                }
            } else {
                let t = ty(self.vty(v));
                self.load(&t, &Local::Named(OUTS[k - 1]).into(), 8)
            };
            self.put(v, &x);
        }
        Ok(())
    }

    /// A drop or release whose type can reach a hook runs in the drop step,
    /// whose return resumes here with the hooks' failure merged.
    pub(super) fn hook_drop(&mut self, inst: &Inst) {
        match *inst {
            Inst::Drop { address, ty, fail } => {
                let at = self.addr(address);
                self.drop_step("TYPED", u64::from(ty.0), at, (int(0), int(0)));
                if !self.input.failures.drop_is_mechanical(ty) {
                    self.failed_test(fail);
                }
            }
            Inst::Release { node, ty, .. } => {
                let at = self.pointer(node);
                self.drop_step("RELEASE_NODE", u64::from(ty.0), at, (int(0), int(0)));
            }
            _ => unreachable!(
                "the dispatcher selected only a frame-storage or frame-charge instruction"
            ),
        }
    }

    /// A `seq.truncate` whose rows can reach a hook cuts elements `[to, old)` in
    /// the drop step, as one range item of drop function `element` (ascending,
    /// FAIL-12). A cut of nothing transfers nothing, since a range item's limit
    /// is never 0.
    pub(super) fn hook_cut(
        &mut self,
        element: u64,
        data: Value,
        (to, old): (Value, Value),
        t: TypeId,
        fail: Option<BlockId>,
    ) {
        let more = self.cmp(Predicate::Ult, &Type::I64, &to, &old);
        let (cut, done) = (self.label("hook_cut"), self.label("hook_cut_done"));
        self.cond(&more, cut, done);
        self.block(cut);
        self.drop_step("TYPED", element, data, (to, old));
        if !self.input.failures.drop_is_mechanical(t) {
            self.failed_test(fail);
        }
        self.br(done);
        self.block(done);
    }

    fn drop_step(&mut self, kind: &str, aux: u64, at: Value, (index, limit): (Value, Value)) {
        let step = "hirsel_rt_drop_step";
        self.code
            .unit
            .declared
            .entry(step.to_owned())
            .or_insert_with(|| rt_signature(step));
        let resume = self.cast(Cast::PtrToInt, &Type::Ptr, &Value::global(step), &Type::I32);
        let kind = compute_rt::DROP_KINDS
            .iter()
            .position(|k| *k == kind)
            .unwrap() as u64;
        let words = [
            (int(kind), Type::I64),
            (int(aux), Type::I64),
            (at, Type::I64),
            (index, Type::I64),
            (limit, Type::I64),
        ];
        self.transfer(&resume, &words, &DROP_CELLS);
    }

    /// FAIL-17 in a step function: a frame past the stack limit is refused with
    /// a `Stack` cause, and cleanup runs with the limit raised by its reserve.
    pub(super) fn stack_check(&mut self, fail: Option<BlockId>) {
        let param: Value = Local::Param(0).into();
        let end = self.bin(Binary::Add, &Type::I64, &param, &int(self.stride()));
        let base = self.cast(
            Cast::PtrToInt,
            &Type::Ptr,
            &Value::global("activations"),
            &Type::I64,
        );
        let base = self.bin(
            Binary::Add,
            &Type::I64,
            &base,
            &int(compute_rt::ROOT_FRAME_BYTES + ENTRY_STRIDE),
        );
        let used = self.bin(Binary::Sub, &Type::I64, &end, &base);
        let limit_at = self.code.invocation(compute_rt::INVOCATION_STACK_LIMIT);
        let limit = self.load(&Type::I32, &limit_at, 4);
        let limit = self.zext(&Type::I32, &limit, &Type::I64);
        let over = self.cmp(Predicate::Ugt, &Type::I64, &used, &limit);
        let (bad, ok) = (self.label("deep"), self.label("shallow"));
        self.cond(&over, bad, ok);
        self.block(bad);
        self.cause(8);
        let profile = self.input.profile;
        let raised = u64::from(profile.stack_bytes) + u64::from(profile.cleanup_bytes);
        let limit_at = self.code.invocation(compute_rt::INVOCATION_STACK_LIMIT);
        self.store(&Type::I32, &int(raised), &limit_at, 4);
        self.propagate_to(fail);
        self.block(ok);
    }

    /// A code pointer is the table index of the function that enters it;
    /// a descriptor holds one (PROG-9).
    pub(super) fn code_ref(&mut self, inst: &Inst) -> Lower<()> {
        let module = self.input.module;
        let (Inst::FunctionRef { result, function }
        | Inst::DescriptorRef {
            result, function, ..
        }) = *inst
        else {
            unreachable!(
                "the descriptor writer is called only for function or descriptor references"
            )
        };
        if module.functions[function.index()].body.is_none() {
            return refuse(format!(
                "a code pointer to {}, which has no body",
                module.render_instance(module.functions[function.index()].instance)
            ));
        }
        let target = match *inst {
            Inst::DescriptorRef { .. } => self.plan.descriptor(function),
            _ => self.plan.code_name(module, function),
        };
        self.put_as(result, &Value::global(target), &Type::Ptr);
        Ok(())
    }
}

fn site_signature(module: &Module, sig: SigId) -> FnSig {
    let sig = &module.signatures[sig.index()];
    let mut params: Vec<Type> = Vec::new();
    if sig.dest.is_some() {
        params.push(Type::Ptr);
    }
    for p in &sig.params {
        params.push(match p.value() {
            Some(t) => ty(t),
            None => Type::Ptr,
        });
    }
    params.extend(std::iter::repeat_n(Type::Ptr, out_slots(&sig.results)));
    params.push(Type::I64);
    let result = sig
        .results
        .first()
        .map_or(Type::Void, |r| wide(r.ty()).unwrap_or(ty(r.ty())));
    FnSig::plain(result, params)
}

/// `<symbol>.t(i64 frame)`: enters D function `f` by transfer, its arguments and
/// results in the frame's cells.
pub(super) fn thunk(
    input: &Input<'_>,
    plan: &Plan,
    f: FuncId,
    sink: &mut dyn Sink,
    unit: &mut Unit,
) {
    let module = input.module;
    let site = plan.takes_site(module, f);
    let callee = signature(module, f, site);
    let sig = &module.signatures[module.functions[f.index()].signature.index()];
    let nres = sig.results.len();
    let high = sig.results.first().and_then(|r| wide(r.ty()));
    let (params, results, _) = transfer_cells(module, f);
    let attrs = FnAttrs {
        linkage: plan.linkage(f),
        nounwind: true,
        ..FnAttrs::default()
    };
    sink.begin_function(
        &plan.step_entry(f),
        &FnSig::plain(Type::Void, [Type::I64]),
        &[Local::Param(0)],
        &attrs,
    );
    for name in &OUTS[..nres.saturating_sub(1)] {
        sink.alloca(Local::Named(name), &Type::bytes(32), 16);
    }
    if high.is_some() {
        sink.alloca(HIGH_HALF, &Type::bytes(16), 16);
    }
    let mut c = Code {
        sink,
        unit,
        next: 0,
    };
    let param: Value = Local::Param(0).into();
    let frame = c.cast(Cast::IntToPtr, &Type::I64, &param, &Type::Ptr);
    let mut args = Vec::with_capacity(callee.params.len());
    for (k, &off) in params.iter().enumerate() {
        let at = c.offset(&frame, off as i128);
        let want = callee.params[k].ty.clone();
        args.push(c.cell_load(&want, &at));
    }
    for name in OUTS.iter().take(nres.saturating_sub(1)) {
        args.push(Local::Named(name).into());
    }
    if high.is_some() {
        args.push(HIGH_HALF.into());
    }
    if site {
        let at = c.offset(&frame, compute_rt::FRAME_CALLER_SITE as i128);
        args.push(c.load(&Type::I64, &at, 8));
    }
    let first = c.call_named(&plan.name(f), callee, &args);
    let status_at = c.invocation(compute_rt::INVOCATION_STATUS);
    let status = c.load(&Type::I32, &status_at, 4);
    let stopped = c.cmp(
        Predicate::Uge,
        &Type::I32,
        &status,
        &int(compute_rt::STATUS_ADDRESS),
    );
    let (stop, go) = (Label::plain("stopped"), Label::plain("returned"));
    c.cond(&stopped, stop, go);
    c.block(go);
    for (k, (t, &off)) in sig.results.iter().map(|r| r.ty()).zip(&results).enumerate() {
        let x = match (k, &high) {
            (0, Some(half)) => c.join_halves(half, first.as_ref().unwrap()),
            (0, None) => first.clone().unwrap(),
            _ => c.load(&ty(t), &Local::Named(OUTS[k - 1]).into(), 8),
        };
        let x = c.cell_in(&x, &ty(t));
        let at = c.offset(&frame, off as i128);
        c.cell_store(&x, &at);
    }
    let at = c.offset(&frame, compute_rt::FRAME_PARENT as i128);
    let parent = c.load(&Type::I32, &at, 4);
    let next = Value::global(compute_rt::NEXT_FRAME);
    c.store(&Type::I32, &parent, &next, 4);
    c.effect(Operation::Return(None));
    c.block(stop);
    c.store(&Type::I32, &int(0), &next, 4);
    c.effect(Operation::Return(None));
    c.sink.end_function();
}
