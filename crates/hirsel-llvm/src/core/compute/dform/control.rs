//! Edges and terminators: returns, raises and propagation (W3.3, W3.4).

use super::*;

impl Dfn<'_, '_> {
    /// A D function's entry: its places, then its parameters.
    pub(super) fn entry(&mut self) -> Lower<()> {
        let body = self.body;
        for (i, &slot) in body.slots.iter().enumerate() {
            let (bytes, align) = self.place(slot)?;
            self.code.sink.alloca(
                Local::Slot(i),
                &Type::bytes(bytes.max(1)),
                align.max(1) as u32,
            );
        }
        let charges = body.frame_obligations();
        for a in &charges {
            self.code.sink.alloca(
                Local::FrameCharge(a.index()),
                &Type::bytes(compute_rt::FRAME_CHARGE_BYTES),
                8,
            );
        }
        for a in &charges {
            let slot: Value = Local::FrameCharge(a.index()).into();
            let active = self.offset(&slot, compute_rt::FRAME_CHARGE_ACTIVE as i128);
            self.store(&Type::I32, &int(0), &active, 4);
        }
        let entry = body.blocks[0].params.get(&body.pools.values).unwrap();
        for (i, &p) in entry.iter().enumerate() {
            self.put(p, &Local::Param(i).into());
        }
        self.br(Label::block(0));
        Ok(())
    }

    /// Where edge `e` jumps: its target, or the block of its copy when it
    /// has arguments. Each lowering of an edge gets its own block, since a
    /// step region lowers its blocks twice (W8).
    pub(super) fn edge(&mut self, e: EdgeId) -> Label {
        let edge = &self.body.edges[e.index()];
        if edge.args.len == 0 {
            self.target(edge.target.index())
        } else {
            Label::edge(self.code.counter(), e.0)
        }
    }
    /// The parallel copy of an edge with arguments, in its own block `at`.
    pub(super) fn edge_block(&mut self, at: Label, e: EdgeId) {
        let body = self.body;
        let edge = &body.edges[e.index()];
        if edge.args.len == 0 {
            return;
        }
        self.block(at);
        let args = edge.args.get(&body.pools.values).unwrap();
        let params = body.blocks[edge.target.index()]
            .params
            .get(&body.pools.values)
            .unwrap();
        let values: Vec<Value> = args.iter().map(|&v| self.numeric(v)).collect();
        for (&p, x) in params.iter().zip(&values) {
            self.put(p, x);
        }
        let to = self.target(edge.target.index());
        self.br(to);
    }

    pub(super) fn terminator(&mut self, bi: usize) -> Lower<()> {
        let body = self.body;
        match body.terminators[bi] {
            Terminator::Jump(e) => {
                let to = self.edge(e);
                self.br(to);
                self.edge_block(to, e);
            }
            Terminator::Branch { condition, yes, no } => {
                let (c, t) = self.typed(condition);
                let c = self.cmp(Predicate::Ne, &t, &c, &int(0));
                let (y, n) = (self.edge(yes), self.edge(no));
                self.cond(&c, y, n);
                self.edge_block(y, yes);
                self.edge_block(n, no);
            }
            Terminator::Switch {
                value,
                arms,
                otherwise,
            } => {
                let (x, t) = self.typed(value);
                let arms = arms.get(&body.pools.arms).unwrap();
                let cases: Vec<(i128, Label)> = arms
                    .iter()
                    .map(|arm| (i128::from(arm.value), self.edge(arm.edge)))
                    .collect();
                let default = self.edge(otherwise);
                self.effect(Operation::Switch(&t, &x, default, &cases));
                for (arm, &(_, at)) in arms.iter().zip(&cases) {
                    self.edge_block(at, arm.edge);
                }
                self.edge_block(default, otherwise);
            }
            Terminator::Return(values) => {
                let values = values.get(&body.pools.values).unwrap();
                if self.frame.is_some() {
                    self.step_return(values);
                    return Ok(());
                }
                for (k, &v) in values.iter().enumerate().skip(1) {
                    let (x, t) = self.typed(v);
                    let out: Value = Local::Param(self.params + k - 1).into();
                    self.store(&t, &x, &out, 8);
                }
                let failed = self.code.invocation(compute_rt::INVOCATION_FAILED);
                self.store(&Type::I32, &int(0), &failed, 4);
                match values.first() {
                    Some(&v) => {
                        let (x, t) = self.typed(v);
                        let x = match wide(self.vty(v)) {
                            Some(half) => self.split_return(&t, &x, &half, values.len()),
                            None => x,
                        };
                        let t = self.result.clone();
                        self.effect(Operation::Return(Some((&t, &x))));
                    }
                    None => self.effect(Operation::Return(None)),
                }
            }
            Terminator::Raise { cause, cleanup } => {
                let site = (self.site.clone(), Type::I64);
                match cause {
                    RaiseCause::Unwrap(address) => {
                        let program = hirsel_core_ir::unwrap_program(
                            address,
                            body,
                            &self.module().types,
                            self.input.recipes,
                            PHYSICAL,
                        );
                        let global = self.code.unit.unwrap_program(program);
                        let value = match address {
                            Some(a) => self.addr(a),
                            None => int(0),
                        };
                        self.rt(
                            "hirsel_rt_unwrap",
                            &[site, (value, Type::I64), (Value::global(global), Type::Ptr)],
                        );
                    }
                    RaiseCause::Bounds => self.cause(1),
                    RaiseCause::Capacity {
                        requested,
                        available,
                    } => {
                        let requested = self.typed(requested);
                        let available = self.typed(available);
                        let tag = hirsel_core_layout::abi_layout::CAUSE_KIND_START + 6;
                        self.rt(
                            "hirsel_rt_record",
                            &[site, requested, available, (int(tag), Type::I64)],
                        );
                    }
                    RaiseCause::Fail(address) | RaiseCause::Assert { text: address, .. } => {
                        let msg = self.addr(address);
                        let data = self.load_at(&Type::I32, &msg, 4);
                        let at = self.offset_word(&msg, 8);
                        let length = self.load_at(&Type::I64, &at, 8);
                        let at = self.offset_word(&msg, 16);
                        let tag = self.load_at(&Type::I64, &at, 8);
                        self.rt(
                            "hirsel_rt_record",
                            &[
                                site,
                                (data, Type::I32),
                                (length, Type::I64),
                                (tag, Type::I64),
                            ],
                        );
                    }
                }
                self.propagate_to(cleanup);
            }
            Terminator::Propagate => self.br(PROPAGATE),
            Terminator::Unreachable => self.effect(Operation::Unreachable),
        }
        Ok(())
    }

    /// W3.2: a 256-bit first result's high half goes through the out slot past
    /// the results' own; its low half is returned.
    fn split_return(&mut self, t: &Type, x: &Value, half: &Type, results: usize) -> Value {
        let Type::Vector(lanes, _) = *half else {
            unreachable!("W3.2 selects split-return lowering only for a vector half")
        };
        let low: Vec<i32> = (0..lanes as i32).collect();
        let high: Vec<i32> = (lanes as i32..2 * lanes as i32).collect();
        let upper = self.emit(Operation::Shuffle(t, x, &Value::Poison, &high));
        let out: Value = Local::Param(self.params + results - 1).into();
        self.store(half, &upper, &out, 16);
        self.emit(Operation::Shuffle(t, x, &Value::Poison, &low))
    }
}
