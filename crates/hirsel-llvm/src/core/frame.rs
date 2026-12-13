use super::*;

fn block_order(body: &Body) -> Vec<usize> {
    let mut seen = vec![false; body.blocks.len()];
    let mut pending = vec![(0usize, false)];
    let mut result = Vec::with_capacity(body.blocks.len());
    while let Some((b, exit)) = pending.pop() {
        if exit {
            result.push(b);
            continue;
        }
        if std::mem::replace(&mut seen[b], true) {
            continue;
        }
        pending.push((b, true));
        let mut target = |block: BlockId| pending.push((block.index(), false));
        let mut edge = |e: EdgeId| target(body.edges[e.index()].target);
        match &body.terminators[b] {
            Terminator::Jump(e) => edge(*e),
            Terminator::Branch { yes, no, .. } => {
                edge(*no);
                edge(*yes);
            }
            Terminator::Switch {
                arms, otherwise, ..
            } => {
                edge(*otherwise);
                for arm in arms.get(&body.pools.arms).unwrap() {
                    edge(arm.edge);
                }
            }
            Terminator::Raise {
                cleanup: Some(block),
                ..
            } => target(*block),
            _ => {}
        }
        for inst in body.blocks[b].insts.get(&body.insts).unwrap() {
            if let Some(block) = inst.fail(body) {
                target(block);
            }
        }
    }
    result.reverse();
    result
}

pub(super) fn place_size(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    place: PlaceTy,
) -> u64 {
    match place {
        PlaceTy::Value(t) => size(t),
        PlaceTy::Declared(t)
            if matches!(
                module.types[t.index()].repr,
                hirsel_core_layout::Repr::Resource | hirsel_core_layout::Repr::Region
            ) =>
        {
            8
        }
        PlaceTy::Declared(t) => match &recipes[t.index()].layout {
            hirsel_core_layout::Layout::Fixed(layout) => layout.size,
            _ => unreachable!("address parameter has a fixed native place"),
        },
    }
}

pub(super) fn return_slots_and_scoped(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    sig: &Signature,
    body: &Body,
    constants: &[Option<u64>],
) -> (
    hirsel_core_ir::extent::ReturnSlots,
    hirsel_core_ir::extent::ScopedSlots,
) {
    let returns = if let Some(t) = sig.dest
        && body.slots.contains(&PlaceTy::Declared(t))
    {
        let order = block_order(body);
        hirsel_core_ir::extent::ReturnSlots::new(
            body,
            &module.signatures,
            t,
            place_size(module, recipes, PlaceTy::Declared(t)),
            constants,
            &order,
        )
    } else {
        Default::default()
    };
    let mut scoped = hirsel_core_ir::extent::scoped_slots(body, &module.signatures);
    for (slot, coalesced) in returns.slots.iter().enumerate() {
        if *coalesced {
            scoped.slots[slot] = false;
        }
    }
    (returns, scoped)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn glue_emitter<'a>(
    module: &'a Module,
    recipes: &'a [hirsel_core_layout::RecipeRow],
    failures: &'a failure::Failures,
    facts: bool,
    body: &'a Body,
    abi: abi::Return,
    has_status: bool,
    caller_site: Value,
    sink: &'a mut dyn Sink,
    items: &'a mut Items,
) -> FunctionEmitter<'a> {
    FunctionEmitter {
        function: None,
        restore_context: false,
        level: None,
        analyses: None,
        append_fast: false,
        shadow_callee: None,
        module,
        body,
        recipes,
        abi,
        has_status,
        failures,
        constants: &[],
        observe_charge: false,
        facts,
        aliases: None,
        pointer_origins: Box::default(),
        caller_site,
        caller_site_owner: int(0),
        debug_location: None,
        anchor: None,
        relocatable_sites: false,
        fixed_sites: &[],
        test_hooks: cfg!(test),
        value_slots: Vec::new(),
        static_vectors: None,
        literals: Vec::new(),
        address_slots: Vec::new(),
        null_guard: Default::default(),
        returns: Default::default(),
        scoped: hirsel_core_ir::extent::ScopedSlots::none(body.slots.len()),
        live: None,
        scoped_ended: false,
        current: None,
        exits: Vec::new(),
        exit_live: Some(Vec::new()),
        raised_exit: None,
        law: None,
        step_labels: Default::default(),
        unchecked_steps: false,
        step_neutral: Some(&[]),
        step_counter: None,
        neutral_step_call: false,
        contain: Default::default(),
        row: 0,
        view_invariants: Vec::new(),
        view_ends_before_exit: false,
        empty_bounds: hirsel_core_ir::byte_scopes::NativeRows::empty(),
        sink,
        items,
        next: 0,
        fixed_point: None,
        fixed_rank: None,
        coverage: None,
    }
}

impl FunctionEmitter<'_> {
    pub(super) fn slot_home(&self, slot: SlotId) -> Value {
        Value::from(if self.returns.slots.get(slot.index()) == Some(&true) {
            Local::DEST
        } else {
            Local::Slot(slot.index())
        })
    }

    pub(super) fn allocate_storage(&mut self) {
        for (i, t) in self.body.slots.iter().enumerate() {
            if self.returns.slots.get(i) == Some(&true) {
                continue;
            }
            let (bytes, align) = self.place_layout(*t);
            self.sink
                .alloca(Local::Slot(i), &Type::bytes(bytes), align as u32);
        }
        for storage in self.body.frame_obligations() {
            let i = storage.index();
            self.sink.alloca(Local::FrameCharge(i), &Type::I64, 8);
            let active = Local::FrameActive(i);
            self.sink.alloca(active, &Type::I8, 1);
            self.store(&Type::I8, &int(0), &Value::Local(active), 1);
        }
    }

    pub(super) fn frame(&mut self, inst: &Inst) {
        match *inst {
            Inst::FrameAdmit {
                storage,
                admitted,
                available,
                charge,
                overflow,
                replace,
            } => {
                let slot = Value::Local(Local::FrameCharge(storage.index()));
                let charge = self.numeric(charge);
                let (ok, room) = self.frame_admit(&charge, overflow);
                let flag = self.zext(&Type::I1, &ok, &Type::I8);
                if replace {
                    let n = self.counter();
                    let update = Label::new("frame_replace", n);
                    let done = Label::new("frame_replaced", n);
                    self.likely(&ok, update, done);
                    self.block(update);
                    self.refund_frame_charge(&slot);
                    self.store(&Type::I64, &charge, &slot, 8);
                    self.br(done);
                    self.block(done);
                } else {
                    self.store(&Type::I64, &charge, &slot, 8);
                    let active = Value::Local(Local::FrameActive(storage.index()));
                    self.store(&Type::I8, &flag, &active, 1);
                }
                self.put(admitted, &flag);
                self.put(available, &room);
            }
            Inst::FrameActive { storage, result } => {
                let active = Value::Local(Local::FrameActive(storage.index()));
                let flag = self.load(&Type::I8, &active, 1);
                self.put(result, &flag);
            }
            Inst::FrameRefund { storage } => {
                self.refund_frame_charge(&Value::Local(Local::FrameCharge(storage.index())));
                let active = Value::Local(Local::FrameActive(storage.index()));
                self.store(&Type::I8, &int(0), &active, 1);
            }
            _ => unreachable!(
                "frame lowering is selected only for frame charge, reserve and refund instructions"
            ),
        }
    }
}
