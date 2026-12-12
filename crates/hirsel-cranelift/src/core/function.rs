use super::*;
mod carrier;

use cranelift_codegen::ir::{
    BlockArg, MemFlagsData as MemFlags, StackSlotData, StackSlotKind, Value, condcodes::IntCC,
};
#[derive(Clone, Copy)]
pub(super) struct Address {
    pub base: Value,
    pub offset: i32,
}
impl From<Value> for Address {
    fn from(base: Value) -> Self {
        Self { base, offset: 0 }
    }
}
enum AddressValue {
    Direct(Address),
    // Address IDs are evaluated snapshots, unlike immutable CoreIR values.
    // A repeatedly assigned ID retains its latest snapshot across control flow.
    Snapshot(ir::StackSlot),
}

pub(super) struct PendingRaise {
    pub kind: u8,
    pub target: Option<BlockId>,
    pub anchor: Option<Anchor>,
    pub srcloc: ir::SourceLoc,
    pub block: ir::Block,
}

pub(super) struct Function<'a, 'b, 'c> {
    pub b: FunctionBuilder<'a>,
    pub object: &'b mut ObjectModule,
    pub body: &'c Body,
    pub input: &'c c::Module,
    pub failures: &'c c::failure::Failures,
    pub instance: &'c InstanceKey,
    pub layouts: &'c [hirsel_core_layout::RecipeRow],
    pub values: Vec<Value>,
    /// The upper 16 bytes of each 32-byte vector value.
    pub high: Vec<Value>,
    addresses: Vec<AddressValue>,
    pub blocks: Vec<ir::Block>,
    pub slots: Vec<place::SlotHome>,
    pub frame_obligations: std::collections::HashMap<AddressId, ir::StackSlot>,
    pub functions: &'c [cranelift_module::FuncId],
    pub statics: &'c [cranelift_module::DataId],
    pub descriptors: &'c [Option<cranelift_module::DataId>],
    pub signatures: &'c [abi::Signature],
    private: &'c [Option<(abi::Signature, cranelift_module::FuncId)>],
    pub pack_signatures: &'c [Option<abi::Signature>],
    pub glues: &'c drop::Glues,
    pub task_entries: &'c task_entry::Glues,
    pub context: Value,
    pub caller_site: Value,
    pub caller_site_owner: Value,
    pub anchor: Option<Anchor>,
    pub srcloc: ir::SourceLoc,
    pub site_symbols:
        &'c std::cell::RefCell<std::collections::HashMap<ItemId, cranelift_module::DataId>>,
    pub site_constants: &'c std::cell::RefCell<sites::Constants>,
    pub debug: bool,
    pub signature: &'c abi::Signature,
    pub result_storage: Option<Value>,
    record_dest: Option<Value>,
    /// By value: the constant an `Inst::Const` defines.
    pub constants: &'c [Option<u64>],
    pub put_lanes_scratch: Option<ir::StackSlot>,
    /// This function's core signature, for how its copies split.
    pub core_signature: &'c c::Signature,
    pub raise_blocks: Vec<PendingRaise>,
    /// Which `address` bases are compared with null (FAIL-15 `Null`).
    pub null_guard: hirsel_core_ir::null_guard::NullGuard,
    /// The shared cold block a null pointer an `address` would leave branches
    /// to: it stops the run with `Null`.
    pub null_stop: Option<ir::Block>,
    pub raise_lookup: std::collections::HashMap<(u8, Option<BlockId>, Option<Anchor>), ir::Block>,
    pub site_reference: Option<ir::GlobalValue>,
    pub cause_owner_reference: Option<ir::GlobalValue>,
    pub propagation: Option<ir::Block>,
    pub cause_slot: Option<ir::StackSlot>,
    pub calls: calls::Calls<'c>,
    pub testing: bool,
    pub empty_bounds: &'c c::byte_scopes::NativeRows,
    pub scope_omitted: Option<cranelift_frontend::Variable>,
    pub contain: super::contain::State,
    pub observe_charge: bool,
    pub(super) law: Option<c::law::Hooks>,
    pub(super) coverage: Option<super::coverage::Flags>,
}

pub(super) fn emit(
    object: &mut ObjectModule,
    mut b: FunctionBuilder<'_>,
    id: FuncId,
    signature: &abi::Signature,
    tables: &super::Tables<'_>,
    coverage: Option<&super::coverage::Record>,
    empty_bounds: &c::byte_scopes::NativeRows,
) -> Result<()> {
    let function = &tables.input.functions[id.index()];
    let body = function.body.as_ref().unwrap();
    let (input, layouts, signatures, functions, statics) = (
        tables.input,
        tables.layouts,
        tables.signatures,
        tables.functions,
        tables.statics,
    );
    let blocks: Vec<_> = body.blocks.iter().map(|_| b.create_block()).collect();
    for (i, cold) in super::cfg::cold_blocks(body).into_iter().enumerate() {
        if cold {
            b.set_cold_block(blocks[i]);
        }
    }
    b.append_block_params_for_function_params(blocks[0]);
    for (i, block) in body.blocks.iter().enumerate().skip(1) {
        for v in block.params.get(&body.pools.values).unwrap() {
            let t = body.values[v.index()];
            b.append_block_param(blocks[i], super::float_simd::ssa_type(t));
            if simd::two_halves(t) {
                b.append_block_param(blocks[i], super::float_simd::ssa_type(t));
            }
        }
    }
    let missing = Value::from_u32(0);
    let mut values = vec![missing; body.values.len()];
    let mut high = if function.versioned {
        vec![missing; body.values.len()]
    } else {
        Vec::new()
    };
    for (i, block) in body.blocks.iter().enumerate().skip(1) {
        let mut physical = b.block_params(blocks[i]).iter().copied();
        for &id in block.params.get(&body.pools.values).unwrap() {
            values[id.index()] = physical.next().unwrap();
            if simd::two_halves(body.values[id.index()]) {
                high[id.index()] = physical.next().unwrap();
            }
        }
    }
    let fills = c::fills::fills(input, body);
    let mut definitions = vec![0u32; body.addresses.len()];
    let mut defined_in = vec![usize::MAX; body.addresses.len()];
    for (block, row) in body.blocks.iter().enumerate() {
        for inst in row.insts.get(&body.insts).unwrap() {
            if let Inst::Address { address, .. } = *inst {
                definitions[address.index()] += 1;
                defined_in[address.index()] = block;
            }
        }
    }
    for (block, row) in body.blocks.iter().enumerate() {
        let mut used = |address: AddressId| {
            // Entry definitions dominate every use. A later evaluated address
            // used outside its block can be a loop's last snapshot; it is not
            // necessarily a dominating SSA definition, even with one emitter.
            let definition = defined_in[address.index()];
            if definition != 0 && definition != block {
                definitions[address.index()] = 2;
            }
        };
        for inst in row.insts.get(&body.insts).unwrap() {
            match *inst {
                Inst::Address { address, .. } => {
                    if let AddressBase::Address(parent) = body.addresses[address.index()].base {
                        used(parent);
                    }
                }
                Inst::Read { address, .. }
                | Inst::Store { address, .. }
                | Inst::PutLanes { to: address, .. }
                | Inst::Pointer { address, .. }
                | Inst::Case { address, .. }
                | Inst::SetCase { address, .. }
                | Inst::Drop { address, .. }
                | Inst::Closure { to: address, .. }
                | Inst::Grow {
                    carrier: address, ..
                }
                | Inst::Alloc {
                    place: AllocPlace::LentFrame(address),
                    ..
                } => used(address),
                Inst::Carrier { to, kind } => {
                    used(to);
                    match kind {
                        c::CarrierKind::Slice { from, .. }
                        | c::CarrierKind::Column { from, .. }
                        | c::CarrierKind::MapGroups { from }
                        | c::CarrierKind::LocatorWindow { from }
                        | c::CarrierKind::FrozenView { from } => used(from),
                        c::CarrierKind::Frame { storage, .. } => used(storage),
                        _ => {}
                    }
                }
                Inst::Copy { to, from, .. }
                | Inst::Move { to, from, .. }
                | Inst::SeqPush {
                    carrier: to, from, ..
                }
                | Inst::SeqPop {
                    carrier: to,
                    to: from,
                }
                | Inst::Exchange { a: to, b: from } => {
                    used(to);
                    used(from);
                }
                Inst::SeqTruncate { carrier, .. } => used(carrier),
                Inst::Call { call } => {
                    let site = &body.calls[call.index()];
                    if let Callee::Closure(addr) = site.callee {
                        used(addr);
                    }
                    for arg in site.args.get(&body.pools.args).unwrap() {
                        if let Arg::Address(address) = *arg {
                            used(address);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Terminator::Raise { cause, .. } = body.terminators[block] {
            cause.addresses().for_each(&mut used);
        }
    }
    // A fused loop publishes its last evaluated address, which may be read
    // after a guarded exit even though the body does not dominate that read.
    for fill in fills.iter().flatten() {
        definitions[fill.store.index()] = 2;
    }
    let addresses = definitions
        .into_iter()
        .map(|n| {
            if n > 1 {
                AddressValue::Snapshot(b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                )))
            } else {
                AddressValue::Direct(Value::from_u32(0).into())
            }
        })
        .collect();
    let order = cfg::order(body);
    let constants = &tables.failures.constants[id.index()];
    let core_signature = &input.signatures[function.signature.index()];
    let returns = if let Some(t) = core_signature.dest
        && body.slots.contains(&PlaceTy::Declared(t))
    {
        let (size, _) = super::place::storage(input, layouts, PlaceTy::Declared(t))?;
        c::extent::ReturnSlots::new(body, &input.signatures, t, size, constants, &order)
    } else {
        Default::default()
    };
    b.switch_to_block(blocks[0]);
    let mut frame_obligations = std::collections::HashMap::new();
    for address in body.frame_obligations() {
        let obligation =
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        let inactive = b.ins().iconst(types::I8, 0);
        b.ins().stack_store(types::I64, inactive, obligation, 8);
        frame_obligations.insert(address, obligation);
    }
    let params = b.block_params(blocks[0]).to_vec();
    let context = b.ins().get_pinned_reg(types::I64);
    let result_storage = signature.indirect.then(|| params[0]);
    let caller_site = if signature.pack_export {
        b.ins().iconst(types::I64, 0)
    } else {
        *params.last().unwrap()
    };
    let caller_site_owner = sites::caller_site_owner(
        &mut b,
        input.track_pack_owners
            && c::source::inherits_site(&input.instances[function.instance.index()]),
        context,
    );
    let record_dest = signature
        .record
        .map(|record| abi::record_place(&mut b, record, signature.ok.map_or(8, |ok| ok.align)));
    let mut physical = params[usize::from(signature.indirect)..].iter().copied();
    let mut logical = body.blocks[0]
        .params
        .get(&body.pools.values)
        .unwrap()
        .iter();
    if signature.pack_export {
        let result_place = physical.next().unwrap();
        if signature.dest {
            values[logical.next().unwrap().index()] = result_place;
        }
    } else if signature.dest || signature.record.is_some() {
        values[logical.next().unwrap().index()] =
            record_dest.unwrap_or_else(|| physical.next().unwrap());
    }
    for (&id, record) in logical.zip(&signature.param_records) {
        values[id.index()] = if let Some(record) = *record {
            let mut incoming = [Value::from_u32(0); 2];
            for value in &mut incoming[..record.fields().len()] {
                *value = physical.next().unwrap();
            }
            let place = abi::record_place(&mut b, record, 8);
            abi::store_record(&mut b, record, place, &incoming);
            place
        } else {
            let low = physical.next().unwrap();
            if simd::two_halves(body.values[id.index()]) {
                high[id.index()] = physical.next().unwrap();
            }
            let t = body.values[id.index()];
            let native = super::float_simd::ssa_type(t);
            if simd::two_halves(t) {
                high[id.index()] = super::float_simd::reinterpret(&mut b, native, high[id.index()]);
            }
            super::float_simd::reinterpret(&mut b, native, low)
        };
    }
    let mut slots = Vec::new();
    for (i, &s) in body.slots.iter().enumerate() {
        if returns.slots.get(i) == Some(&true) {
            let dest = body.blocks[0].params.get(&body.pools.values).unwrap()[0];
            slots.push(place::SlotHome::Result(values[dest.index()]));
            continue;
        }
        let (size, align) = super::place::storage(input, layouts, s)?;
        slots.push(place::SlotHome::Stack(b.create_sized_stack_slot(
            StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                u32::try_from(size.max(1)).map_err(|_| {
                    error("native stack slot exceeds Cranelift's u32 representation")
                })?,
                align.trailing_zeros() as u8,
            ),
        )));
    }
    let coverage = coverage.map(|record| super::coverage::Flags::new(record, object, b.func));
    let scope_omitted = (!empty_bounds.is_empty()).then(|| b.declare_var(types::I8));
    let mut f = Function {
        b,
        object,
        body,
        input,
        failures: tables.failures,
        instance: &input.instances[function.instance.index()],
        layouts,
        values,
        high,
        addresses,
        blocks,
        slots,
        frame_obligations,
        functions,
        statics,
        descriptors: tables.descriptors,
        signatures,
        private: tables.private,
        pack_signatures: tables.pack_signatures,
        context,
        caller_site,
        caller_site_owner,
        anchor: None,
        srcloc: ir::SourceLoc::default(),
        site_symbols: &tables.site_symbols,
        site_constants: &tables.site_constants,
        debug: tables.debug,
        glues: tables.glues,
        task_entries: tables.task_entries,
        signature,
        result_storage,
        record_dest,
        constants,
        put_lanes_scratch: None,
        core_signature,
        raise_blocks: Vec::with_capacity(4),
        null_guard: hirsel_core_ir::null_guard::NullGuard::new(input, body, core_signature),
        null_stop: None,
        raise_lookup: Default::default(),
        site_reference: None,
        cause_owner_reference: None,
        propagation: None,
        cause_slot: None,
        testing: tables.test_admissions,
        empty_bounds,
        scope_omitted,
        contain: super::contain::State::new(body, empty_bounds),
        observe_charge: tables.observe_charge,
        law: c::law::Hooks::pick(input, function, body, layouts),
        calls: calls::Calls::new(
            tables,
            body.edges
                .iter()
                .map(|e| e.args.len as usize)
                .max()
                .unwrap_or(0),
        ),
        coverage,
    };
    // The entry flag, before anything in the body can stop it.
    f.set_flag(0, None);
    f.open_leave_credit();
    for i in order {
        let block = &body.blocks[i];
        if i != 0 {
            f.b.switch_to_block(f.blocks[i]);
        }
        f.law_enter(i)?;
        let fill = fills.get(i).copied().flatten();
        let original_index =
            if let Some(fill) = fill {
                let store = block.insts.get(&body.insts).unwrap().iter().position(|inst|
                matches!(inst, Inst::Store { address, .. } if *address == fill.store)).unwrap();
                let index = block.insts.start as usize + store;
                f.at_anchor(
                    body.inst_anchors.get(index).copied().flatten(),
                    index as u32 + 1,
                );
                Some(f.bulk_fill(fill)?)
            } else {
                None
            };
        for (offset, inst) in block.insts.get(&body.insts).unwrap().iter().enumerate() {
            let index = block.insts.start as usize + offset;
            f.at_anchor(
                body.inst_anchors.get(index).copied().flatten(),
                index as u32 + 1,
            );
            f.contain.row = index;
            if returns.copies.get(index) == Some(&true) {
                continue;
            }
            if !matches!((fill, inst), (Some(fill), Inst::Store { address, .. }) if fill.store == *address)
            {
                f.instruction(inst)?;
            }
        }
        if let (Some(fill), Some(index)) = (fill, original_index) {
            f.set(fill.index, index);
        }
        f.at_anchor(block.anchor, body.insts.len() as u32 + i as u32 + 1);
        match &body.terminators[i] {
            Terminator::Return(range) => {
                if !body.parked_returns.contains(&BlockId(i as u32)) {
                    f.law_leave(true)?;
                }
                let mut results = std::mem::take(&mut f.calls.results);
                results.clear();
                for &v in range.get(&body.pools.values).unwrap() {
                    f.push_abi_parts(v, &mut results, true);
                }
                if let Some(record) = signature.record {
                    if body.parked_returns.contains(&BlockId(i as u32)) {
                        results.extend(record.fields().iter().map(|&(_, t)| f.bits(t, 0)));
                    } else {
                        abi::load_record(&mut f.b, record, f.record_dest.unwrap(), &mut results);
                    }
                }
                results.push(f.b.ins().iconst(types::I8, 0));
                signature.return_(&mut f.b, &results, result_storage);
                f.calls.results = results;
            }
            Terminator::Jump(e) => {
                let mut args = std::mem::take(&mut f.calls.edges[0]);
                let target = f.edge(*e, &mut args);
                f.b.ins().jump(target, &args);
                f.calls.edges[0] = args;
            }
            Terminator::Branch { condition, yes, no } => {
                f.law_reach(i)?;
                let cond = f.get(*condition);
                if let Some(flag) = f.decision(i) {
                    // `no` then `yes`: the taken arm's flag is the first plus
                    // whether the condition held.
                    f.set_flag(flag, Some(cond));
                }
                let mut ya = std::mem::take(&mut f.calls.edges[0]);
                let mut na = std::mem::take(&mut f.calls.edges[1]);
                let yes = f.edge(*yes, &mut ya);
                let no = f.edge(*no, &mut na);
                f.b.ins().brif(cond, yes, &ya, no, &na);
                f.calls.edges = [ya, na];
            }
            Terminator::Switch {
                value,
                arms,
                otherwise,
            } => {
                let value = f.get(*value);
                // Arms are the scrutinee's bits, unsigned as in Eval (a wider one never
                // matches); dense runs become a `br_table`. Entries carry no arguments,
                // so each arm enters through a block that also sets its coverage flag.
                let width = f.b.func.dfg.value_type(value).bits();
                let fits = |v: u64| width >= 64 || v >> width == 0;
                let mut args = std::mem::take(&mut f.calls.edges[0]);
                let flags = f.decision(i);
                let arms = arms.get(&body.pools.arms).unwrap();
                let mut switch = cranelift_frontend::Switch::new();
                let mut entries = Vec::with_capacity(arms.len() + 1);
                for (n, arm) in arms.iter().enumerate().filter(|(_, a)| fits(a.value)) {
                    let entry = f.b.create_block();
                    switch.set_entry(u128::from(arm.value), entry);
                    entries.push((n as u32, arm.edge, entry));
                }
                let other = f.b.create_block();
                switch.emit(&mut f.b, value, other);
                entries.push((arms.len() as u32, *otherwise, other));
                for (n, edge, entry) in entries {
                    f.b.switch_to_block(entry);
                    if let Some(flag) = flags {
                        f.set_flag(flag + n, None);
                    }
                    let target = f.edge(edge, &mut args);
                    f.b.ins().jump(target, &args);
                }
                f.calls.edges[0] = args;
            }
            Terminator::Unreachable => {
                f.b.ins().trap(ir::TrapCode::unwrap_user(1));
            }
            Terminator::Raise { cause, cleanup } => {
                match cause {
                    RaiseCause::Unwrap(address) => f.record_unwrap(*address)?,
                    RaiseCause::Bounds => f.record_failure(1)?,
                    RaiseCause::Fail(address) => f.record_string(*address)?,
                    assert @ RaiseCause::Assert { .. } => f.record_assert(*assert)?,
                    RaiseCause::Capacity {
                        requested,
                        available,
                    } => {
                        let (requested, available) = (f.get(*requested), f.get(*available));
                        f.record_capacity(requested, available)?
                    }
                }
                f.fail_to(*cleanup);
            }
            Terminator::Propagate => f.fail_to(None),
        }
    }
    f.emit_failure_blocks()?;
    f.b.seal_all_blocks();
    f.b.finalize(f.object.target_config());
    Ok(())
}

impl Function<'_, '_, '_> {
    pub fn get(&self, v: ValueId) -> Value {
        self.values[v.index()]
    }
    fn parts(&self, v: ValueId) -> impl Iterator<Item = Value> {
        let high = simd::two_halves(self.body.values[v.index()]).then(|| self.high[v.index()]);
        std::iter::once(self.get(v)).chain(high)
    }
    pub fn set(&mut self, v: ValueId, value: Value) {
        self.values[v.index()] = value;
    }
    pub fn addr(&mut self, a: AddressId) -> Value {
        let address = self.addr_parts(a);
        self.materialize(address)
    }
    pub fn addr_parts(&mut self, a: AddressId) -> Address {
        match self.addresses[a.index()] {
            AddressValue::Direct(value) => value,
            AddressValue::Snapshot(slot) => self
                .b
                .ins()
                .stack_load(types::I64, types::I64, slot, 0)
                .into(),
        }
    }
    pub fn materialize(&mut self, address: Address) -> Value {
        if address.offset == 0 {
            address.base
        } else {
            self.b
                .ins()
                .iadd_imm_s(address.base, i64::from(address.offset))
        }
    }
    pub fn offset_address(&mut self, address: Address, offset: u64) -> Address {
        let offset = i64::from(address.offset).wrapping_add(offset as i64);
        if let Ok(offset) = i32::try_from(offset) {
            Address {
                base: address.base,
                offset,
            }
        } else {
            self.b.ins().iadd_imm_s(address.base, offset).into()
        }
    }
    fn edge(&self, e: EdgeId, args: &mut Vec<BlockArg>) -> ir::Block {
        let edge = &self.body.edges[e.index()];
        args.clear();
        args.extend(
            edge.args
                .get(&self.body.pools.values)
                .unwrap()
                .iter()
                .flat_map(|&v| self.parts(v).map(BlockArg::from)),
        );
        self.blocks[edge.target.index()]
    }
    fn bits(&mut self, t: Ty, bits: u64) -> Value {
        match ty(t) {
            types::F32 => self
                .b
                .ins()
                .f32const(ir::immediates::Ieee32::with_bits(bits as u32)),
            types::F64 => self
                .b
                .ins()
                .f64const(ir::immediates::Ieee64::with_bits(bits)),
            t => self.b.ins().iconst(t, bits as i64),
        }
    }
    fn instruction(&mut self, inst: &Inst) -> Result<()> {
        match *inst {
            Inst::Simd { .. }
            | Inst::SimdTernary { .. }
            | Inst::SimdShuffle { .. }
            | Inst::SimdExtract { .. } => self.simd_instruction(inst)?,
            Inst::PutLanes { to, vector, count } => self.put_lanes(to, vector, count)?,
            Inst::Const { result, bits } => {
                let v = self.bits(self.body.values[result.index()], bits);
                self.set(result, v);
            }
            Inst::LayoutConst { .. } => unreachable!("engine-private operands are resolved"),
            Inst::Pointer { result, address } => {
                let pointer = self.addr(address);
                self.set(result, pointer);
            }
            Inst::ReadStatic { result, data } => {
                let global = self
                    .object
                    .declare_data_in_func(self.statics[data.index()], self.b.func);
                let v = self.b.ins().symbol_value(types::I64, global);
                self.set(result, v);
            }
            Inst::FunctionRef { result, function } => {
                let func = self.calls.reference(
                    self.object,
                    &mut self.b,
                    self.functions[function.index()],
                );
                let v = self.b.ins().func_addr(types::I64, func);
                self.set(result, v);
            }
            Inst::DescriptorRef {
                result, function, ..
            } => {
                let data = self.descriptors[function.index()]
                    .expect("every described function of the unit has a descriptor");
                let global = self.object.declare_data_in_func(data, self.b.func);
                let v = self.b.ins().symbol_value(types::I64, global);
                self.set(result, v);
            }
            Inst::CompactWidth { result, word, .. } => {
                let v = self.get(word);
                self.set(result, v);
            }
            Inst::Unary {
                result,
                op,
                operand,
                fail,
            } => {
                let v = self.get(operand);
                let t = self.body.values[operand.index()];
                let v = match op {
                    UnaryOp::Neg if t.is_float() => self.b.ins().fneg(v),
                    UnaryOp::Neg => {
                        let zero = self.b.ins().iconst(ty(t), 0);
                        let (value, overflow) = self.b.ins().ssub_overflow(zero, v);
                        self.guard(overflow, 0, fail)?;
                        value
                    }
                    UnaryOp::Not => self.b.ins().icmp_imm_s(ir::condcodes::IntCC::Equal, v, 0),
                    UnaryOp::BitNot => self.b.ins().bnot(v),
                };
                self.set(result, v);
            }
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail,
            } => {
                let t = self.body.values[left.index()];
                let l = self.get(left);
                let r = self.get(right);
                let v = if op.can_fail(t) {
                    let safe = c::failure::constant_safe(op, t, self.constants[right.index()]);
                    self.checked_binary(op, t, l, r, safe, fail)?
                } else {
                    self.binary(op, t, l, r)?
                };
                self.set(result, v);
            }
            Inst::Compare {
                result,
                op,
                left,
                right,
            } => {
                let t = self.body.values[left.index()];
                let l = self.get(left);
                let r = self.get(right);
                let v = self.compare(op, t, l, r);
                self.set(result, v);
            }
            Inst::Convert {
                result,
                flag,
                operand,
                mode,
            } => {
                let from = self.body.values[operand.index()];
                let to = self.body.values[result.index()];
                let v = self.get(operand);
                let (v, f) = self.convert(mode, from, to, v);
                self.set(result, v);
                if let Some(flag) = flag {
                    self.set(flag, f.unwrap());
                }
            }
            Inst::IntArith {
                result,
                flag,
                op,
                mode,
                left,
                right,
            } => {
                let t = self.body.values[left.index()];
                let l = self.get(left);
                let r = self.get(right);
                let (v, f) = self.arith(op, mode, t, l, r);
                self.set(result, v);
                if let Some(flag) = flag {
                    self.set(flag, f);
                }
            }
            Inst::MulAdd {
                result,
                left,
                right,
                addend,
            } => {
                let l = self.get(left);
                let r = self.get(right);
                let a = self.get(addend);
                let v = self.b.ins().fma(l, r, a);
                self.set(result, v);
            }
            Inst::ScalarUnary {
                result,
                op,
                operand,
            } => {
                let v = self.get(operand);
                let v = self.scalar_unary(op, v)?;
                self.set(result, v);
            }
            // A read hint has no observable effect, so Cranelift emits nothing for it.
            Inst::StorageLive { slot } => self.zero_slot(slot)?,
            Inst::StorageDead { .. }
            | Inst::BuiltinUse { .. }
            | Inst::LoopIteration
            | Inst::Prefetch { .. } => {}
            Inst::Address { address, fail } => {
                let v = self.address(address, fail)?;
                match self.addresses[address.index()] {
                    AddressValue::Direct(_) => {
                        self.addresses[address.index()] = AddressValue::Direct(v)
                    }
                    AddressValue::Snapshot(slot) => {
                        let v = self.materialize(v);
                        self.b.ins().stack_store(types::I64, v, slot, 0);
                    }
                }
            }
            Inst::Read {
                result,
                address,
                mode,
            } => {
                let mut a = self.addr_parts(address);
                let result_ty = self.body.values[result.index()];
                if matches!(result_ty, Ty::Vector(_)) {
                    self.load_vector(result, a);
                    return Ok(());
                }
                if mode == c::ReadMode::PackEntry {
                    let handle = self.materialize(a);
                    a = self.b.ins().band_imm_s(handle, -2).into();
                } else if let Some(offset) = mode.locator_offset() {
                    a.base = self.b.ins().iadd_imm(a.base, offset as i64);
                }
                let flags = MemFlags::new();
                let mut v = self.b.ins().load(ty(result_ty), flags, a.base, a.offset);
                if matches!(mode, c::ReadMode::DescriptorCode | c::ReadMode::PackEntry) {
                    let at = self.materialize(a);
                    v = self.b.ins().iadd(at, v);
                }
                self.set(result, v);
            }
            Inst::Store { address, value } => {
                let a = self.addr_parts(address);
                if matches!(self.body.values[value.index()], Ty::Vector(_)) {
                    self.store_vector(value, a);
                    return Ok(());
                }
                let v = self.get(value);
                self.b.ins().store(MemFlags::new(), v, a.base, a.offset);
            }
            Inst::UpdateMask {
                result,
                mask,
                field,
                initialized,
            } => {
                let v = self.get(mask);
                let bit = 1u64 << field;
                let v = if initialized {
                    self.b.ins().bor_imm_s(v, bit as i64)
                } else {
                    self.b.ins().band_imm_s(v, !bit as i64)
                };
                self.set(result, v);
            }
            Inst::Call { call } => {
                let call = &self.body.calls[call.index()];
                if self
                    .law
                    .as_ref()
                    .is_some_and(|law| law.delegates(self.input, call.callee))
                {
                    self.law_hook(None, hirsel_core_layout::law::DELEGATE, None)?;
                }
                if let Callee::Runtime(op) = call.callee {
                    return self.runtime_call(op, call);
                }
                if let Callee::PackExport(v) = call.callee {
                    let signature = self.pack_signatures[call.signature.index()]
                        .as_ref()
                        .unwrap();
                    let mut args = std::mem::take(&mut self.calls.args);
                    args.clear();
                    args.push(self.context);
                    let actual = call.args.get(&self.body.pools.args).unwrap();
                    let rest = if signature.dest {
                        let Arg::Address(dest) = actual[0] else {
                            unreachable!("destination-passing calls take an address first")
                        };
                        args.push(self.addr(dest));
                        &actual[1..]
                    } else {
                        args.push(self.b.ins().iconst(types::I64, 0));
                        actual
                    };
                    for &arg in rest {
                        match arg {
                            Arg::Value(v) => self.push_abi_parts(v, &mut args, false),
                            Arg::Address(a) => args.push(self.addr(a)),
                        }
                    }
                    let target = self.get(v);
                    let sig = self.calls.pack_indirect(
                        &mut self.b,
                        call.signature.index(),
                        &signature.clif,
                    );
                    let inst = self.b.ins().call_indirect(sig, target, &args);
                    self.calls.args = args;
                    let status = self.b.inst_results(inst)[0];
                    self.call_failure(status, call.fail)?;
                    return Ok(());
                }
                let public = &self.signatures[call.signature.index()];
                let (signature, direct) = match call.callee {
                    Callee::Direct(f) => match &self.private[f.index()] {
                        Some((sig, id)) => (sig, Some(*id)),
                        None => (public, Some(self.functions[f.index()])),
                    },
                    _ => (public, None),
                };
                let storage = signature
                    .indirect
                    .then(|| self.calls.storage(&mut self.b, signature.size));
                let mut args = std::mem::take(&mut self.calls.args);
                args.clear();
                if let Some(storage) = storage {
                    args.push(storage);
                }
                if !matches!(call.callee, Callee::Direct(f) if self.private[f.index()].is_some()) {
                    args.push(self.context);
                }
                let actual = call.args.get(&self.body.pools.args).unwrap();
                let dest = if signature.dest || signature.record.is_some() {
                    let Arg::Address(dest) = actual[0] else {
                        unreachable!("a destination or record is passed first by address")
                    };
                    Some(self.addr(dest))
                } else {
                    None
                };
                let mut closure_code = None;
                let mut closure_env = None;
                if let Callee::Closure(addr) = call.callee {
                    let at = self.addr(addr);
                    closure_code = Some(self.b.ins().load(types::I64, MemFlags::new(), at, 0));
                    closure_env = Some(self.b.ins().load(types::I64, MemFlags::new(), at, 8));
                }
                if signature.dest {
                    args.push(dest.unwrap());
                }
                let param_records = if let Some(env) = closure_env {
                    args.push(env);
                    &signature.param_records[1..]
                } else {
                    &signature.param_records[..]
                };
                for (&arg, record) in actual[usize::from(dest.is_some())..]
                    .iter()
                    .zip(param_records)
                {
                    match arg {
                        Arg::Value(v) => self.push_abi_parts(v, &mut args, false),
                        Arg::Address(a) => {
                            let address = self.addr(a);
                            if let Some(record) = *record {
                                abi::load_record(&mut self.b, record, address, &mut args);
                            } else {
                                args.push(address);
                            }
                        }
                    }
                }
                let site = match call.callee {
                    Callee::Direct(f) if !self.input.passes_caller_site(f) => {
                        self.b.ins().iconst(types::I64, 0)
                    }
                    _ => self.site()?,
                };
                args.push(site);
                let inst = match call.callee {
                    Callee::Direct(_) => {
                        let f = self
                            .calls
                            .reference(self.object, &mut self.b, direct.unwrap());
                        self.b.ins().call(f, &args)
                    }
                    Callee::Indirect(v) => {
                        let v = self.get(v);
                        let sig = self.calls.indirect(
                            &mut self.b,
                            call.signature.index(),
                            &signature.clif,
                        );
                        self.b.ins().call_indirect(sig, v, &args)
                    }
                    Callee::Closure(_) => {
                        let code = closure_code.unwrap();
                        let sig = self.calls.indirect(
                            &mut self.b,
                            call.signature.index(),
                            &signature.clif,
                        );
                        self.b.ins().call_indirect(sig, code, &args)
                    }
                    Callee::Runtime(_) | Callee::PackExport(_) => unreachable!("emitted above"),
                };
                self.calls.args = args;
                let mut returned = [Value::from_u32(0); 3];
                let len = self.b.inst_results(inst).len();
                returned[..len].copy_from_slice(self.b.inst_results(inst));
                let mut results = std::mem::take(&mut self.calls.results);
                results.clear();
                signature.unpack(&mut self.b, &returned[..len], storage, |value| {
                    results.push(value)
                });
                let status = results.pop().unwrap();
                if !self.failures.call_is_infallible(call.callee) {
                    self.call_failure(status, call.fail)?;
                }
                if signature.record.is_some() {
                    abi::store_result(&mut self.b, signature, dest.unwrap(), &results);
                }
                let mut physical = results.iter().copied();
                for &v in call.results.get(&self.body.pools.values).unwrap() {
                    let t = self.body.values[v.index()];
                    let native = super::float_simd::ssa_type(t);
                    for part in 0..=usize::from(simd::two_halves(t)) {
                        let value = super::float_simd::reinterpret(
                            &mut self.b,
                            native,
                            physical.next().unwrap(),
                        );
                        self.set_vector_part(v, part, value);
                    }
                }
                self.calls.results = results;
            }
            Inst::Closure { to, code, env } => {
                let to = self.addr(to);
                let code = self.get(code);
                let env = self.get(env);
                self.b.ins().store(MemFlags::new(), code, to, 0);
                self.b.ins().store(MemFlags::new(), env, to, 8);
            }
            Inst::Carrier { to, kind } => self.write_carrier(to, kind),
            _ => self.memory(inst)?,
        }
        Ok(())
    }
}
