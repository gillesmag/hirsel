//! The closed sequence instructions and `exchange` over wasm32 memory.
//! A sequence carrier's header holds its data address (an `i32`), its length
//! and its capacity at bytes 0, 8 and 16; a columns carrier's scatters and
//! gathers a row across its columns; a map carrier's holds its entries, `slots`
//! and capacity there, and its elements are entries, of which only the Live
//! ones (`meta` not 0) hold a key and value.

use super::*;
use hirsel_core_layout::{Body as RowBody, Layout};

const EXCHANGE: Local = Local::Named("exchange");
const CUT_INDEX: Local = Local::Named("cut_index");
const CUT_FAILED: Local = Local::Named("cut_failed");
const CUT_ROW: Local = Local::Named("cut_row");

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

impl Dfn<'_, '_> {
    pub(super) fn closed_places(&mut self) -> Lower<()> {
        let body = self.body;
        let mut exchange = 0;
        let mut cut_row = 0;
        for inst in &body.insts {
            match *inst {
                Inst::Exchange { a, .. } => {
                    exchange = exchange.max(self.place(body.addresses[a.index()].ty)?.0);
                }
                Inst::SeqTruncate { carrier, .. } => {
                    if let CarrierShape::Columns { row_size, .. } = self.carrier_shape(carrier) {
                        cut_row = cut_row.max(row_size.max(1));
                    }
                }
                _ => {}
            }
        }
        if exchange != 0 {
            self.code.sink.alloca(EXCHANGE, &Type::bytes(exchange), 16);
        }
        if cut_row != 0 {
            self.code.sink.alloca(CUT_ROW, &Type::bytes(cut_row), 16);
        }
        if body
            .insts
            .iter()
            .any(|i| matches!(i, Inst::SeqTruncate { .. }))
        {
            self.code.sink.alloca(CUT_INDEX, &Type::I64, 8);
            self.code.sink.alloca(CUT_FAILED, &Type::I32, 4);
        }
        Ok(())
    }

    pub(super) fn closed(&mut self, inst: &Inst) -> Lower<()> {
        let i64 = Type::I64;
        match *inst {
            Inst::SeqPush { carrier, from } => {
                let shape = self.carrier_shape(carrier);
                let at = self.addr(carrier);
                let len_at = self.offset_word(&at, 8);
                let len = self.load_at(&i64, &len_at, 8);
                let from = self.addr(from);
                match shape {
                    CarrierShape::Seq { stride, .. } => {
                        let slot = self.element_at(&at, &len, stride);
                        self.move_bytes(&slot, &from, stride);
                    }
                    CarrierShape::Columns { parts, .. } => {
                        let data = self.data(&at);
                        let cap_at = self.offset_word(&at, 16);
                        let cap = self.load_at(&i64, &cap_at, 8);
                        let bases = self.column_bases(&data, &cap, &parts);
                        self.scatter_columns(&bases, &parts, &from, &len);
                    }
                }
                let len = self.bin(Binary::Add, &i64, &len, &int(1));
                self.store_at(&i64, &len, &len_at, 8);
            }
            Inst::SeqPop { carrier, to } => {
                let shape = self.carrier_shape(carrier);
                let at = self.addr(carrier);
                let len_at = self.offset_word(&at, 8);
                let len = self.load_at(&i64, &len_at, 8);
                let len = self.bin(Binary::Sub, &i64, &len, &int(1));
                self.store_at(&i64, &len, &len_at, 8);
                let to = self.addr(to);
                match shape {
                    CarrierShape::Seq { stride, .. } => {
                        let slot = self.element_at(&at, &len, stride);
                        self.move_bytes(&to, &slot, stride);
                    }
                    CarrierShape::Columns { parts, .. } => {
                        let data = self.data(&at);
                        let cap_at = self.offset_word(&at, 16);
                        let cap = self.load_at(&i64, &cap_at, 8);
                        let bases = self.column_bases(&data, &cap, &parts);
                        self.gather_columns(&bases, &parts, &to, &len);
                    }
                }
            }
            Inst::SeqTruncate {
                carrier, to, fail, ..
            } => {
                let at = self.addr(carrier);
                let to = self.word(to);
                let len_at = self.offset_word(&at, 8);
                let old = self.load_at(&i64, &len_at, 8);
                self.store_at(&i64, &to, &len_at, 8);
                if let Some(t) = hirsel_core_ir::cut_row(inst)
                    && needs_drop(self.module(), self.input.recipes, t)
                {
                    if self.plan.classes.hook_drops.contains(&(self.f, self.at)) {
                        let element = crate::core::compute::drop::cut_element(
                            self.module(),
                            &self.plan.classes,
                            t,
                        );
                        let data = self.data(&at);
                        self.hook_cut(element, data, (to, old), t, fail);
                    } else {
                        let shape = self.carrier_shape(carrier);
                        self.cut(&at, &to, &old, &shape, t, fail);
                    }
                }
            }
            Inst::Exchange { a, b } => {
                let size = self.place(self.body.addresses[a.index()].ty)?.0;
                if size == 0 {
                    return Ok(());
                }
                let (a, b) = (self.addr(a), self.addr(b));
                let (a, b) = (self.checked(&a, size), self.checked(&b, size));
                let temp: Value = EXCHANGE.into();
                self.memmove(&temp, &a, size);
                self.memmove(&a, &b, size);
                self.memmove(&b, &temp, size);
            }
            _ => unreachable!("not a closed instruction"),
        }
        Ok(())
    }

    fn carrier_shape(&self, carrier: AddressId) -> CarrierShape {
        let place = self.body.addresses[carrier.index()].ty;
        let types = &self.module().types;
        match hirsel_core_ir::closed_edge(types, place) {
            Some(FieldTy::Seq(item)) => CarrierShape::Seq {
                stride: PHYSICAL
                    .held_size(types, self.input.recipes, Repr::Own, item)
                    .0,
                meta: None,
            },
            Some(FieldTy::Columns(row)) => {
                let row_size = PHYSICAL
                    .held_size(types, self.input.recipes, Repr::Own, row)
                    .0;
                let parts = if let FieldTy::Inline(t) = row.as_ref()
                    && let RowBody::Record(fields) = &types[t.index()].body
                    && !fields.is_empty()
                {
                    let Layout::Fixed(fixed) = &self.input.recipes[t.index()].layout else {
                        unreachable!("columns record row has fixed layout");
                    };
                    fields
                        .iter()
                        .enumerate()
                        .map(|(k, f)| {
                            (
                                fixed.offsets[0][k],
                                PHYSICAL
                                    .held_size(types, self.input.recipes, Repr::Own, &f.ty)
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
                let e = PHYSICAL.map_entry(types, self.input.recipes, k, v);
                CarrierShape::Seq {
                    stride: e.stride,
                    meta: Some(e.meta),
                }
            }
            _ => unreachable!("wf: a closed instruction names a sequence, columns or map carrier"),
        }
    }

    fn column_bases(&mut self, data: &Value, cap: &Value, parts: &[(u64, u64)]) -> Vec<Value> {
        let mut bases = Vec::with_capacity(parts.len());
        let mut base = data.clone();
        for (k, &(_, stride)) in parts.iter().enumerate() {
            bases.push(base.clone());
            if k + 1 < parts.len() && stride > 0 {
                let bytes = self.bin(Binary::Mul, &Type::I64, cap, &int(stride));
                let up = self.bin(Binary::Add, &Type::I64, &bytes, &int(7));
                let rounded = self.bin(Binary::And, &Type::I64, &up, &int(!7u64 as i64));
                base = self.bin(Binary::Add, &Type::I64, &base, &rounded);
            }
        }
        bases
    }

    fn scatter_columns(
        &mut self,
        bases: &[Value],
        parts: &[(u64, u64)],
        from: &Value,
        index: &Value,
    ) {
        for (base, &(field_off, stride)) in bases.iter().zip(parts) {
            if stride == 0 {
                continue;
            }
            let off = self.bin(Binary::Mul, &Type::I64, index, &int(stride));
            let dst = self.bin(Binary::Add, &Type::I64, base, &off);
            let src = self.offset_word(from, field_off);
            self.move_bytes(&dst, &src, stride);
        }
    }

    fn gather_columns(&mut self, bases: &[Value], parts: &[(u64, u64)], to: &Value, index: &Value) {
        for (base, &(field_off, stride)) in bases.iter().zip(parts) {
            if stride == 0 {
                continue;
            }
            let off = self.bin(Binary::Mul, &Type::I64, index, &int(stride));
            let src = self.bin(Binary::Add, &Type::I64, base, &off);
            let dst = self.offset_word(to, field_off);
            self.move_bytes(&dst, &src, stride);
        }
    }

    fn data(&mut self, at: &Value) -> Value {
        let data = self.load_at(&Type::I32, at, 4);
        self.zext(&Type::I32, &data, &Type::I64)
    }

    fn element_at(&mut self, at: &Value, index: &Value, stride: u64) -> Value {
        let data = self.data(at);
        let off = self.bin(Binary::Mul, &Type::I64, index, &int(stride));
        self.bin(Binary::Add, &Type::I64, &data, &off)
    }

    fn move_bytes(&mut self, to: &Value, from: &Value, bytes: u64) {
        let to = self.checked(to, bytes);
        let from = self.checked(from, bytes);
        self.memmove(&to, &from, bytes);
    }

    fn memmove(&mut self, to: &Value, from: &Value, bytes: u64) {
        self.intrinsic(
            "llvm.memmove.p0.p0.i32",
            Type::Void,
            &[
                ptr(to.clone()),
                ptr(from.clone()),
                arg(Type::I32, int(bytes)),
                arg(Type::I1, FALSE),
            ],
        );
    }

    /// Drop the cut elements `[to, old)` of row `t` in ascending order, skipping a
    /// map's Vacant entries (`meta` 0) and gathering each columns row into
    /// `CUT_ROW`. A failed drop still cleans the rest, then the merged failure
    /// takes `fail` (FAIL-12).
    fn cut(
        &mut self,
        at: &Value,
        to: &Value,
        old: &Value,
        shape: &CarrierShape,
        t: TypeId,
        fail: Option<BlockId>,
    ) {
        let (i64, i32) = (Type::I64, Type::I32);
        let data = self.data(at);
        let col_state = match shape {
            CarrierShape::Columns { parts, .. } => {
                let cap_at = self.offset_word(at, 16);
                let cap = self.load_at(&i64, &cap_at, 8);
                let bases = self.column_bases(&data, &cap, parts);
                let tmp_ptr: Value = CUT_ROW.into();
                let tmp = self.code.coerce(&tmp_ptr, &Type::Ptr, &Type::I64);
                Some((bases, tmp))
            }
            CarrierShape::Seq { .. } => None,
        };
        let (index, failed): (Value, Value) = (CUT_INDEX.into(), CUT_FAILED.into());
        self.store(&i64, to, &index, 8);
        self.store(&i32, &int(0), &failed, 4);
        let (head, body, live, step, done) = (
            self.label("cut_head"),
            self.label("cut_body"),
            self.label("cut_live"),
            self.label("cut_step"),
            self.label("cut_done"),
        );
        self.br(head);
        self.block(head);
        let i = self.load(&i64, &index, 8);
        let more = self.cmp(Predicate::Ult, &i64, &i, old);
        self.cond(&more, body, done);
        self.block(body);
        let element = match (shape, &col_state) {
            (CarrierShape::Seq { stride, meta }, None) => {
                let off = self.bin(Binary::Mul, &i64, &i, &int(*stride));
                let element = self.bin(Binary::Add, &i64, &data, &off);
                match *meta {
                    Some(meta) => {
                        let m = self.offset_word(&element, meta);
                        let m = self.load_at(&i64, &m, 8);
                        let held = self.cmp(Predicate::Ne, &i64, &m, &int(0));
                        self.cond(&held, live, step);
                    }
                    None => self.br(live),
                }
                element
            }
            (CarrierShape::Columns { parts, .. }, Some((bases, tmp))) => {
                self.gather_columns(bases, parts, tmp, &i);
                self.br(live);
                tmp.clone()
            }
            _ => unreachable!("col_state matches CarrierShape::Columns"),
        };
        self.block(live);
        let site = self.site.clone();
        self.rt(
            "hirsel_rt_drop",
            &[
                (element, i64.clone()),
                (int(t.0), i32.clone()),
                (site, i64.clone()),
            ],
        );
        self.stop_test();
        let p = self.code.invocation(compute_rt::INVOCATION_FAILED);
        let now = self.load(&i32, &p, 4);
        let before = self.load(&i32, &failed, 4);
        let merged = self.bin(Binary::Or, &i32, &before, &now);
        self.store(&i32, &merged, &failed, 4);
        self.br(step);
        self.block(step);
        let next = self.bin(Binary::Add, &i64, &i, &int(1));
        self.store(&i64, &next, &index, 8);
        self.br(head);
        self.block(done);
        if !self.input.failures.drop_is_mechanical(t) {
            let merged = self.load(&i32, &failed, 4);
            let p = self.code.invocation(compute_rt::INVOCATION_FAILED);
            self.store(&i32, &merged, &p, 4);
            let flag = self.cmp(Predicate::Ne, &i32, &merged, &int(0));
            self.branch_failure(&flag, fail, None);
        }
    }
}
