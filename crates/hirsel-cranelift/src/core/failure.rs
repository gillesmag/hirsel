//! Explicit failure edges and FORM #38 status returns. A callee has already
//! recorded its cause; only the instruction that raises one records a new cell.
use super::function::{Function, PendingRaise};
use super::*;
use cranelift_codegen::ir::{MemFlagsData, StackSlotData, StackSlotKind, Value, condcodes::IntCC};
impl Function<'_, '_, '_> {
    fn propagation_block(&mut self) -> ir::Block {
        if let Some(block) = self.propagation {
            block
        } else {
            let block = self.b.create_block();
            self.b.set_cold_block(block);
            self.propagation = Some(block);
            block
        }
    }
    pub fn fail_to(&mut self, target: Option<BlockId>) {
        let block = if let Some(target) = target {
            self.blocks[target.index()]
        } else {
            self.propagation_block()
        };
        self.b.ins().jump(block, &[]);
    }
    pub fn emit_failure_blocks(&mut self) -> Result<()> {
        while let Some(PendingRaise {
            kind,
            target,
            anchor,
            srcloc,
            block,
        }) = self.raise_blocks.pop()
        {
            self.b.switch_to_block(block);
            self.anchor = anchor;
            self.srcloc = srcloc;
            self.b.set_srcloc(srcloc);
            self.record_failure(kind)?;
            self.fail_to(target);
        }
        if let Some(block) = self.null_stop.take() {
            self.b.switch_to_block(block);
            self.b.set_srcloc(ir::SourceLoc::default());
            self.calls.c(
                self.object,
                &mut self.b,
                hirsel_core_null_walk,
                &[],
                &[],
                &[],
            )?;
            self.b.ins().trap(ir::TrapCode::unwrap_user(1));
        }
        if let Some(block) = self.propagation {
            self.b.switch_to_block(block);
            self.b.set_srcloc(ir::SourceLoc::default());
            self.law_leave(false)?;
            let mut results = std::mem::take(&mut self.calls.results);
            results.clear();
            for &t in &self.signature.results[..self.signature.results.len() - 1] {
                let zero = match ty(t) {
                    types::F32 => self.b.ins().f32const(0.0),
                    types::F64 => self.b.ins().f64const(0.0),
                    types::I8X16 => {
                        let zero = self.b.ins().iconst(types::I8, 0);
                        self.b.ins().splat(types::I8X16, zero)
                    }
                    t => self.b.ins().iconst(t, 0),
                };
                results.push(zero);
            }
            results.push(self.b.ins().iconst(types::I8, 1));
            self.signature
                .return_(&mut self.b, &results, self.result_storage);
            self.calls.results = results;
        }
        Ok(())
    }
    pub fn record_failure(&mut self, kind: u8) -> Result<()> {
        // HirselCoreCause in the runtime header, passed by value under the C ABI.
        // Its pointer fields are empty for primitive causes. The site symbol
        // is resolved by the fresh link, so a cached body can move in its file.
        let slot = if let Some(slot) = self.cause_slot {
            slot
        } else {
            let slot = self.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                super::memory_layout::CAUSE_BYTES as u32,
                3,
            ));
            self.cause_slot = Some(slot);
            slot
        };
        let addr = self.b.ins().stack_addr(types::I64, slot, 0);
        let zero = self.b.ins().iconst(types::I64, 0);
        for offset in (0..super::memory_layout::CAUSE_BYTES).step_by(8) {
            self.b
                .ins()
                .store(MemFlagsData::trusted(), zero, addr, offset as i32);
        }
        // The kind is the message's niche word (FORM #75).
        let word = super::memory_layout::cause_kind_word(kind);
        let kind = self.b.ins().iconst(types::I64, word as i64);
        self.b.ins().store(
            MemFlagsData::trusted(),
            kind,
            addr,
            super::memory_layout::CAUSE_KIND as i32,
        );
        let site = self.site()?;
        self.b.ins().store(
            MemFlagsData::trusted(),
            site,
            addr,
            super::memory_layout::CAUSE_SITE as i32,
        );
        self.calls
            .raise(self.object, &mut self.b, self.context, addr)
    }
    pub fn record_unwrap(&mut self, address: Option<AddressId>) -> Result<()> {
        let program = c::unwrap_program(
            address,
            self.body,
            &self.input.types,
            self.layouts,
            hirsel_core_layout::PhysicalLayout::Native64,
        );
        let len = self.b.ins().iconst(types::I64, program.len() as i64);
        let id = self
            .object
            .declare_anonymous_data(false, false)
            .map_err(error)?;
        let mut data = DataDescription::new();
        data.define(program.into_boxed_slice());
        self.object.define_data(id, &data).map_err(error)?;
        let global = self.object.declare_data_in_func(id, self.b.func);
        let program = self.b.ins().symbol_value(types::I64, global);
        let site = self.site()?;
        let value = match address {
            Some(address) => self.addr(address),
            None => self.b.ins().iconst(types::I64, 0),
        };
        let u = Ty::Scalar(Scalar::U64);
        self.c_call(
            hirsel_core_raise_unwrap,
            &[RAW_PTR, u, RAW_PTR, RAW_PTR, u],
            &[],
            &[self.context, site, value, program, len],
        )?;
        Ok(())
    }

    /// A failed `assert(l OP r)`: `Fail("assert")` with both operands rendered.
    pub fn record_assert(
        &mut self,
        [left, right]: [AddressId; 2],
        op: hirsel_core_ir::CompareOp,
    ) -> Result<()> {
        let program = c::assert_program(
            left,
            self.body,
            &self.input.types,
            self.layouts,
            hirsel_core_layout::PhysicalLayout::Native64,
        );
        let len = self.b.ins().iconst(types::I64, program.len() as i64);
        let id = self
            .object
            .declare_anonymous_data(false, false)
            .map_err(error)?;
        let mut data = DataDescription::new();
        data.define(program.into_boxed_slice());
        self.object.define_data(id, &data).map_err(error)?;
        let global = self.object.declare_data_in_func(id, self.b.func);
        let program = self.b.ins().symbol_value(types::I64, global);
        let site = self.site()?;
        let (left, right) = (self.addr(left), self.addr(right));
        let op = self.b.ins().iconst(types::I64, i64::from(c::assert_op(op)));
        let u = Ty::Scalar(Scalar::U64);
        self.c_call(
            hirsel_core_raise_assert,
            &[RAW_PTR, u, RAW_PTR, RAW_PTR, RAW_PTR, u, u],
            &[],
            &[self.context, site, left, right, program, len, op],
        )?;
        Ok(())
    }

    pub fn record_string(&mut self, address: AddressId) -> Result<()> {
        let carrier = self.addr(address);
        let data = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::new(), carrier, 0);
        let len = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::new(), carrier, 8);
        let capacity = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::new(), carrier, 16);
        let site = self.site()?;
        let u = Ty::Scalar(Scalar::U64);
        self.c_call(
            hirsel_core_raise_string,
            &[RAW_PTR, u, RAW_PTR, u, u],
            &[],
            &[self.context, site, data, len, capacity],
        )?;
        Ok(())
    }
    /// `Capacity(c)` for a refused admission (MEM-21).
    pub fn record_capacity(&mut self, requested: Value, available: Value) -> Result<()> {
        let site = self.site()?;
        let u = Ty::Scalar(Scalar::U64);
        self.c_call(
            hirsel_core_raise_capacity,
            &[RAW_PTR, u, u, u],
            &[],
            &[self.context, site, requested, available],
        )?;
        Ok(())
    }
    pub fn guard(&mut self, condition: Value, kind: u8, target: Option<BlockId>) -> Result<()> {
        let key = (kind, target, self.anchor);
        let failed = if let Some(&block) = self.raise_lookup.get(&key) {
            block
        } else {
            let block = self.b.create_block();
            self.b.set_cold_block(block);
            self.raise_blocks.push(PendingRaise {
                kind,
                target,
                anchor: self.anchor,
                srcloc: self.srcloc,
                block,
            });
            self.raise_lookup.insert(key, block);
            block
        };
        let next = self.b.create_block();
        self.b.ins().brif(condition, failed, &[], next, &[]);
        self.b.switch_to_block(next);
        Ok(())
    }
    /// Stop the run with `Null` (FAIL-15) when `pointer`, which an `address` is
    /// about to leave, is null.
    pub fn null_check(&mut self, pointer: Value) {
        let stop = *self.null_stop.get_or_insert_with(|| {
            let block = self.b.create_block();
            self.b.set_cold_block(block);
            block
        });
        let next = self.b.create_block();
        self.b.ins().brif(pointer, next, &[], stop, &[]);
        self.b.switch_to_block(next);
    }
    pub fn call_failure(&mut self, status: Value, target: Option<BlockId>) -> Result<()> {
        let failed = if let Some(target) = target {
            self.blocks[target.index()]
        } else {
            self.propagation_block()
        };
        let next = self.b.create_block();
        self.b.ins().brif(status, failed, &[], next, &[]);
        self.b.switch_to_block(next);
        Ok(())
    }
    pub fn checked_binary(
        &mut self,
        op: BinaryOp,
        t: Ty,
        l: Value,
        r: Value,
        safe: bool,
        fail: Option<BlockId>,
    ) -> Result<Value> {
        use BinaryOp::*;
        let (signed, width) = t.int().unwrap();
        let native = ty(t);
        if let Some(arith) = match op {
            Add => Some(ArithOp::Add),
            Sub => Some(ArithOp::Sub),
            Mul => Some(ArithOp::Mul),
            _ => None,
        } {
            let (value, overflow) = self.arith(arith, ArithMode::Checked, t, l, r);
            self.guard(overflow, 0, fail)?;
            return Ok(value);
        }
        if matches!(op, Shl | Shr) {
            if !safe {
                let outside =
                    self.b
                        .ins()
                        .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, r, i64::from(width));
                self.guard(outside, 0, fail)?;
            }
            return Ok(if op == Shl {
                self.b.ins().ishl(l, r)
            } else if signed {
                self.b.ins().sshr(l, r)
            } else {
                self.b.ins().ushr(l, r)
            });
        }
        if !safe {
            let zero = self.b.ins().icmp_imm_s(IntCC::Equal, r, 0);
            self.guard(zero, 2, fail)?;
            if signed && op != Rem {
                let minus_one = self.b.ins().icmp_imm_s(IntCC::Equal, r, -1);
                let min = self.b.ins().iconst(native, (1u64 << (width - 1)) as i64);
                let is_min = self.b.ins().icmp(IntCC::Equal, l, min);
                let overflow = self.b.ins().band(is_min, minus_one);
                self.guard(overflow, 0, fail)?;
            }
        }
        let divisor = if signed && op == Rem {
            let minus_one = self.b.ins().icmp_imm_s(IntCC::Equal, r, -1);
            let one = self.b.ins().iconst(native, 1);
            self.b.ins().select(minus_one, one, r)
        } else {
            r
        };
        let wide = if width < 32 { types::I32 } else { native };
        let a = self.resize(l, wide, signed);
        let b = self.resize(divisor, wide, signed);
        let value = if op == Rem {
            if signed {
                self.b.ins().srem(a, b)
            } else {
                self.b.ins().urem(a, b)
            }
        } else if signed {
            self.b.ins().sdiv(a, b)
        } else {
            self.b.ins().udiv(a, b)
        };
        Ok(self.resize(value, native, false))
    }
}
