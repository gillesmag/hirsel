//! The closed sequence instructions and `exchange`. A sequence
//! carrier's header holds data, length and capacity at words 0, 1 and 2; a columns
//! carrier's scatters and gathers a row across its columns; a map carrier's holds
//! its entries, `slots` and capacity there, and its elements are entries, of which
//! only the Live ones (`meta` not 0) hold a key and value.
use super::function::Function;
use super::*;
use cranelift_codegen::ir::{StackSlotData, StackSlotKind, Value, condcodes::IntCC};
use hirsel_core_layout::{Body as RowBody, FieldTy, Layout};

enum CarrierShape {
    Seq {
        stride: u64,
        meta: Option<u64>,
    },
    Columns {
        row_size: u64,
        parts: Vec<(u64, u64)>,
    },
}

impl Function<'_, '_, '_> {
    pub(super) fn closed(&mut self, inst: &Inst) -> Result<()> {
        match *inst {
            Inst::SeqPush { carrier, from } => {
                let shape = self.carrier_shape(carrier);
                let (at, from) = (self.addr(carrier), self.addr(from));
                let len = self.load_word(at, 8);
                match shape {
                    CarrierShape::Seq { stride, .. } => {
                        let slot = self.element_at(at, len, stride);
                        self.copy_bytes(slot, from, stride)?;
                    }
                    CarrierShape::Columns { parts, .. } => {
                        let data = self.load_word(at, 0);
                        let cap = self.load_word(at, 16);
                        let bases = self.column_bases(data, cap, &parts);
                        self.scatter_columns(&bases, &parts, from, len)?;
                    }
                }
                let len = self.b.ins().iadd_imm_s(len, 1);
                self.store_word(at, 8, len);
            }
            Inst::SeqPop { carrier, to } => {
                let shape = self.carrier_shape(carrier);
                let (at, to) = (self.addr(carrier), self.addr(to));
                let len = self.load_word(at, 8);
                let len = self.b.ins().iadd_imm_s(len, -1);
                self.store_word(at, 8, len);
                match shape {
                    CarrierShape::Seq { stride, .. } => {
                        let slot = self.element_at(at, len, stride);
                        self.copy_bytes(to, slot, stride)?;
                    }
                    CarrierShape::Columns { parts, .. } => {
                        let data = self.load_word(at, 0);
                        let cap = self.load_word(at, 16);
                        let bases = self.column_bases(data, cap, &parts);
                        self.gather_columns(&bases, &parts, to, len)?;
                    }
                }
            }
            Inst::SeqTruncate {
                carrier,
                to,
                ty,
                fail,
            } => {
                let shape = self.carrier_shape(carrier);
                let at = self.addr(carrier);
                let to = self.get(to);
                let old = self.load_word(at, 8);
                self.store_word(at, 8, to);
                if self.layouts[ty.index()].drop.is_some() {
                    let glue = self.glues.drops[ty.index()].expect("a cut row's drop glue");
                    self.cut(at, to, old, &shape, glue, ty, fail)?;
                }
            }
            Inst::Exchange { a, b } => {
                let ty = self.body.addresses[a.index()].ty;
                let size = super::place::storage(self.input, self.layouts, ty)?.0;
                let (a, b) = (self.addr(a), self.addr(b));
                let slot = self.b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size as u32,
                    3,
                ));
                let tmp = self.b.ins().stack_addr(types::I64, slot, 0);
                self.copy_bytes(tmp, a, size)?;
                self.copy_bytes(a, b, size)?;
                self.copy_bytes(b, tmp, size)?;
            }
            _ => unreachable!("not a closed instruction"),
        }
        Ok(())
    }

    fn carrier_shape(&self, carrier: c::AddressId) -> CarrierShape {
        let place = self.body.addresses[carrier.index()].ty;
        match c::closed_edge(&self.input.types, place) {
            Some(FieldTy::Seq(item)) => CarrierShape::Seq {
                stride: hirsel_core_layout::field_size(&self.input.types, self.layouts, item).0,
                meta: None,
            },
            Some(FieldTy::Columns(row)) => {
                let row_size =
                    hirsel_core_layout::field_size(&self.input.types, self.layouts, row).0;
                let parts = if let FieldTy::Inline(t) = row.as_ref()
                    && let RowBody::Record(fields) = &self.input.types[t.index()].body
                    && !fields.is_empty()
                {
                    let Layout::Fixed(fixed) = &self.layouts[t.index()].layout else {
                        unreachable!("columns record row has fixed layout");
                    };
                    fields
                        .iter()
                        .enumerate()
                        .map(|(k, f)| {
                            (
                                fixed.offsets[0][k],
                                hirsel_core_layout::field_size(
                                    &self.input.types,
                                    self.layouts,
                                    &f.ty,
                                )
                                .0,
                            )
                        })
                        .collect()
                } else {
                    vec![(0, row_size)]
                };
                CarrierShape::Columns { row_size, parts }
            }
            Some(FieldTy::Map(k, v)) => {
                let e = hirsel_core_layout::map_entry(&self.input.types, self.layouts, k, v);
                CarrierShape::Seq {
                    stride: e.stride,
                    meta: Some(e.meta),
                }
            }
            _ => unreachable!("wf: a closed instruction names a sequence, columns or map carrier"),
        }
    }

    fn column_bases(&mut self, data: Value, cap: Value, parts: &[(u64, u64)]) -> Vec<Value> {
        let mut bases = Vec::with_capacity(parts.len());
        let mut base = data;
        for (k, &(_, stride)) in parts.iter().enumerate() {
            bases.push(base);
            if k + 1 < parts.len() && stride > 0 {
                let bytes = self.b.ins().imul_imm_s(cap, stride as i64);
                let up = self.b.ins().iadd_imm_s(bytes, 7);
                let rounded = self.b.ins().band_imm_s(up, -8);
                base = self.b.ins().iadd(base, rounded);
            }
        }
        bases
    }

    fn scatter_columns(
        &mut self,
        bases: &[Value],
        parts: &[(u64, u64)],
        from: Value,
        index: Value,
    ) -> Result<()> {
        for (&base, &(field_off, stride)) in bases.iter().zip(parts) {
            if stride == 0 {
                continue;
            }
            let off = self.b.ins().imul_imm_s(index, stride as i64);
            let dst = self.b.ins().iadd(base, off);
            let src = if field_off == 0 {
                from
            } else {
                self.b.ins().iadd_imm_s(from, field_off as i64)
            };
            self.copy_bytes(dst, src, stride)?;
        }
        Ok(())
    }

    fn gather_columns(
        &mut self,
        bases: &[Value],
        parts: &[(u64, u64)],
        to: Value,
        index: Value,
    ) -> Result<()> {
        for (&base, &(field_off, stride)) in bases.iter().zip(parts) {
            if stride == 0 {
                continue;
            }
            let off = self.b.ins().imul_imm_s(index, stride as i64);
            let src = self.b.ins().iadd(base, off);
            let dst = if field_off == 0 {
                to
            } else {
                self.b.ins().iadd_imm_s(to, field_off as i64)
            };
            self.copy_bytes(dst, src, stride)?;
        }
        Ok(())
    }

    fn element_at(&mut self, at: Value, index: Value, stride: u64) -> Value {
        let data = self.load_word(at, 0);
        let off = self.b.ins().imul_imm_s(index, stride as i64);
        self.b.ins().iadd(data, off)
    }

    fn copy_bytes(&mut self, to: Value, from: Value, bytes: u64) -> Result<()> {
        let n = self.b.ins().iconst(types::I64, bytes as i64);
        if !self.small_copy(to, from, n) {
            let (p, u) = (RAW_PTR, Ty::Scalar(Scalar::U64));
            self.c_call(native_import::memmove, &[p, p, u], &[p], &[to, from, n])?;
        }
        Ok(())
    }

    /// Drop the cut elements `[to, old)` in ascending order, skipping a map's
    /// Vacant entries (`meta` at its offset is 0) and gathering each columns row
    /// into a stack temporary. A failed drop still cleans the rest, then the
    /// merged status takes `fail` (FAIL-12).
    #[allow(clippy::too_many_arguments)]
    fn cut(
        &mut self,
        at: Value,
        to: Value,
        old: Value,
        shape: &CarrierShape,
        glue: cranelift_module::FuncId,
        t: c::TypeId,
        fail: Option<c::BlockId>,
    ) -> Result<()> {
        let mechanical = self.failures.drop_is_mechanical(t);
        let data = self.load_word(at, 0);
        let col_state = match shape {
            CarrierShape::Columns { row_size, parts } => {
                let cap = self.load_word(at, 16);
                let bases = self.column_bases(data, cap, parts);
                let slot = self.b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    (*row_size).max(1) as u32,
                    3,
                ));
                let tmp = self.b.ins().stack_addr(types::I64, slot, 0);
                Some((bases, tmp))
            }
            CarrierShape::Seq { .. } => None,
        };
        let site = self.site()?;
        let glue = self.calls.reference(self.object, &mut self.b, glue);
        let (head, body, step, done) = (
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
        );
        self.b.append_block_param(head, types::I64);
        self.b.append_block_param(head, types::I8);
        self.b.append_block_param(step, types::I8);
        self.b.append_block_param(done, types::I8);
        let ok = self.b.ins().iconst(types::I8, 0);
        self.b.ins().jump(head, &[to.into(), ok.into()]);
        self.b.switch_to_block(head);
        let [i, failed] = [self.b.block_params(head)[0], self.b.block_params(head)[1]];
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, i, old);
        self.b.ins().brif(more, body, &[], done, &[failed.into()]);
        self.b.switch_to_block(body);
        let elem = match (shape, &col_state) {
            (CarrierShape::Seq { stride, meta }, None) => {
                let off = self.b.ins().imul_imm_s(i, *stride as i64);
                let elem = self.b.ins().iadd(data, off);
                if let Some(meta) = *meta {
                    let live = self.b.create_block();
                    let m = self.load_word(elem, meta as usize);
                    self.b.ins().brif(m, live, &[], step, &[failed.into()]);
                    self.b.switch_to_block(live);
                }
                elem
            }
            (CarrierShape::Columns { parts, .. }, Some((bases, tmp))) => {
                self.gather_columns(bases, parts, *tmp, i)?;
                *tmp
            }
            _ => unreachable!("col_state matches CarrierShape::Columns"),
        };
        let call = self.b.ins().call(glue, &[elem, site]);
        let failed = if mechanical {
            failed
        } else {
            let status = self.b.inst_results(call)[0];
            let status = match self.b.func.dfg.value_type(status) {
                types::I8 => status,
                _ => self.b.ins().ireduce(types::I8, status),
            };
            self.b.ins().bor(failed, status)
        };
        self.b.ins().jump(step, &[failed.into()]);
        self.b.switch_to_block(step);
        let failed = self.b.block_params(step)[0];
        let next = self.b.ins().iadd_imm_s(i, 1);
        self.b.ins().jump(head, &[next.into(), failed.into()]);
        self.b.switch_to_block(done);
        if !mechanical {
            let failed = self.b.block_params(done)[0];
            self.call_failure(failed, fail)?;
        }
        Ok(())
    }
}
