use super::key_glue::{
    Code, Derive, KeyOp, byte_storage_ptr, decl_ptr, field_place_ty, node_ptr, seq_wrapper_row,
    storage_ptr,
};
use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_ir::CopyLen;
use hirsel_core_layout::{Body as ShapeBody, FieldTy};

mod drops;
mod walk;
pub(super) use walk::owned_edges;

mod structural;

impl Derive<'_> {
    pub(super) fn clone_function(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        from: ValueId,
        to: ValueId,
    ) -> Result<(), &'static str> {
        self.structural_clone_allowed(ty, true)?;
        if self.module.types[ty.index()].repr == LRepr::Region {
            let from_at = c.address(from, PlaceTy::Declared(ty));
            let to_at = c.address(to, PlaceTy::Declared(ty));
            copy_addr(c, to_at, from_at);
            ret(c, &[]);
            return Ok(());
        }
        if !walk::owned_component(self.module, ty).is_empty() {
            return self.clone_walk(c, ty, from, to);
        }
        if let Some(f) = self.module.types[ty.index()].clone {
            let from_at = c.address(from, PlaceTy::Declared(ty));
            let to_at = c.address(to, PlaceTy::Declared(ty));
            let f = FuncId(f.0);
            let signature = self.module.functions[f.index()].signature;
            let args = PoolRange::push(
                &mut c.body.pools.args,
                [Arg::Address(from_at), Arg::Address(to_at)],
            );
            let results = PoolRange::push(&mut c.body.pools.values, []);
            let call = CallId(c.body.calls.len() as u32);
            c.body.calls.push(CallSite {
                callee: Callee::Direct(f),
                signature,
                args,
                results,
                fail: None,
                cold: false,
            });
            c.inst(Inst::Call { call });
            ret(c, &[]);
            return Ok(());
        }
        if !self.owns(&FieldTy::Inline(TypeRef(ty.0)), &mut vec![]) {
            let from_at = c.address(from, PlaceTy::Declared(ty));
            let to_at = c.address(to, PlaceTy::Declared(ty));
            copy_addr(c, to_at, from_at);
            ret(c, &[]);
            return Ok(());
        }
        let fail = c.block(&[]);
        self.clone_parts(c, ty, from, to, fail)?;
        ret(c, &[]);
        c.start(fail);
        c.end(Terminator::Propagate);
        Ok(())
    }
    fn box_charge(&self, t: TypeId) -> u64 {
        let (repr, recipe) = (self.module.types[t.index()].repr, &self.recipes[t.index()]);
        let logical = held_size(repr, recipe, true).expect("a boxed target has a logical size");
        round8(logical)
    }
    fn seq_charge(&self, c: &mut Code, item: &FieldTy, count: ValueId) -> ValueId {
        let logical = hirsel_core_layout::field_size(&self.module.types, &self.recipes, item).2;
        let l = c.constant(logical);
        let units = c.mul(count, l);
        round8_value(c, units)
    }
    fn owns(&self, field: &FieldTy, seen: &mut Vec<u32>) -> bool {
        match field {
            FieldTy::Seq(_)
            | FieldTy::Columns(_)
            | FieldTy::FrozenBytes
            | FieldTy::Box(_)
            | FieldTy::Rc(_)
            | FieldTy::Arc(_)
            | FieldTy::Shared(_)
            | FieldTy::Map(..)
            | FieldTy::OwnFn(_) => true,
            FieldTy::Array(item, _) => self.owns(item, seen),
            FieldTy::Inline(t) => {
                if self.module.types[t.0 as usize].clone.is_some() {
                    return true;
                }
                if seen.contains(&t.0) {
                    return false;
                }
                seen.push(t.0);
                let body = self.module.types[t.0 as usize].body.clone();
                match body {
                    ShapeBody::Record(fs) => fs.iter().any(|f| self.owns(&f.ty, seen)),
                    ShapeBody::Variant(cs) => cs
                        .iter()
                        .any(|c| c.fields.iter().any(|f| self.owns(&f.ty, seen))),
                }
            }
            _ => false,
        }
    }
    fn clone_parts(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        from: ValueId,
        to: ValueId,
        fail: BlockId,
    ) -> Result<(), &'static str> {
        let places = [from, to].map(|p| c.address(p, PlaceTy::Declared(ty)));
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => self.clone_fields(c, &fs, places, None, fail),
            ShapeBody::Variant(cs) => {
                let tag = c.value(Ty::Scalar(Scalar::U32));
                c.inst(Inst::Case {
                    result: tag,
                    address: places[0],
                });
                let done = c.block(&[]);
                let mut arms = vec![];
                for i in 0..cs.len() {
                    let target = c.block(&[]);
                    arms.push(hirsel_core_ir::SwitchArm {
                        value: i as u64,
                        edge: c.edge(target, &[]),
                    });
                }
                let otherwise = arms.last().unwrap().edge;
                let range = PoolRange::push(
                    &mut c.body.pools.arms,
                    arms[..arms.len() - 1].iter().copied(),
                );
                c.end(Terminator::Switch {
                    value: tag,
                    arms: range,
                    otherwise,
                });
                for (i, case) in cs.into_iter().enumerate() {
                    c.start(c.body.edges[arms[i].edge.index()].target);
                    self.clone_fields(c, &case.fields, places, Some(i as u32), fail)?;
                    c.jump(done, &[]);
                }
                c.start(done);
                Ok(())
            }
        }
    }
    fn clone_fields(
        &mut self,
        c: &mut Code,
        fields: &[hirsel_core_layout::Field],
        places: [AddressId; 2],
        case: Option<u32>,
        fail: BlockId,
    ) -> Result<(), &'static str> {
        let mut srcs = Vec::with_capacity(fields.len());
        for (i, field) in fields.iter().enumerate() {
            let f = &field.ty;
            let x =
                c.project_field_addr(self.module, &mut self.recipes, places[0], case, i as u32, f)?;
            srcs.push((i as u32, f, x));
        }
        if let Some(k) = case {
            c.inst(Inst::SetCase {
                address: places[1],
                case: k,
            });
        }
        let mut owned = Vec::with_capacity(srcs.len());
        for (i, f, x) in srcs {
            let y = c.project_field_addr(self.module, &mut self.recipes, places[1], case, i, f)?;
            if !self.owns(f, &mut vec![]) {
                copy_addr(c, y, x);
                continue;
            }
            if !self.fills(f) && !matches!(f, FieldTy::Array(..)) {
                copy_addr(c, y, x);
            }
            owned.push((f, x, y));
        }
        let mut undo = fail;
        for (f, x, y) in owned {
            self.clone_field(c, f, x, y, undo)?;
            let next = c.block(&[]);
            let here = detour(c);
            c.start(next);
            self.drop_field(c, f, y)?;
            c.jump(undo, &[]);
            c.start(here);
            undo = next;
        }
        Ok(())
    }
    fn clone_work(
        &mut self,
        c: &mut Code,
        work: hirsel_core_ids::work_steps::Work,
        units: ValueId,
        fail: BlockId,
    ) {
        let shift = c.constant(u64::from(work.shift));
        let weight = c.constant(work.weight);
        self.runtime_with_failure(
            c,
            hirsel_core_ir::RtOp::WorkSteps,
            &[units, shift, weight],
            Some(fail),
        );
    }

    fn clone_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        from: AddressId,
        to: AddressId,
        fail: BlockId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Clone)?;
                self.call_checked(c, f, from, to, fail, None);
            }
            FieldTy::Box(t) => {
                let t = TypeId(t.0);
                let one = c.constant(1);
                self.clone_work(c, table::CLONE_ITEM, one, fail);
                let charge = self.box_charge(t);
                let charged = c.constant(charge);
                let size = c.field_size(&FieldTy::Inline(TypeRef(t.0)));
                let kind = AllocKind::own(field.clone());
                let block = alloc_kind(self.module, c, kind, charged, AllocSize::Bytes(size), fail);
                let f = self.function(t, KeyOp::Clone)?;
                let nty = node_ptr(self.module, field.clone());
                let old = c.read_at(from, nty);
                let x = c.address(old, PlaceTy::Declared(t));
                let y = c.address(block, PlaceTy::Declared(t));
                self.call_checked(c, f, x, y, fail, Some((block, charge)));
                c.store_at(to, block);
            }
            FieldTy::Rc(_) | FieldTy::Arc(_) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.read_at(from, nty);
                let shared = c.value(nty);
                c.inst(Inst::Share {
                    to: shared,
                    node,
                    kind: counted(field),
                });
                c.store_at(to, shared);
            }
            FieldTy::Shared(t) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.read_at(from, nty);
                self.runtime(
                    c,
                    hirsel_core_ir::RtOp::SharedShare { item: TypeId(t.0) },
                    &[node],
                );
            }
            FieldTy::Seq(_) if hirsel_core_layout::storage_free(&self.module.types, field) => {}
            FieldTy::Seq(_) | FieldTy::FrozenBytes => {
                let u = Ty::Scalar(Scalar::U64);
                let is_frozen = matches!(field, FieldTy::FrozenBytes);
                let data_ty = if is_frozen {
                    byte_storage_ptr(self.module)
                } else {
                    storage_ptr(self.module, field.clone())
                };
                let done = c.block(&[]);
                let byte = FieldTy::Scalar(Scalar::U8);
                let (item, len) = if let FieldTy::Seq(item) = field {
                    (&**item, c.read_seq_word(from, SeqWord::Len, u))
                } else {
                    let at = c.word_field_addr(from, 1, PlaceTy::Value(u));
                    let meta = c.read_at(at, u);
                    let shareable = self
                        .runtime(c, hirsel_core_ir::RtOp::ShareStaticFrozen, &[meta])
                        .expect("share returns a bool");
                    let (share, copy) = (c.block(&[]), c.block(&[]));
                    c.branch(shareable, share, copy);
                    c.start(share);
                    copy_addr(c, to, from);
                    c.jump(done, &[]);
                    c.start(copy);
                    let one = c.constant(1);
                    let tag = c.binary(BinaryOp::BitAnd, meta, one);
                    let zero = c.constant(0);
                    let static_data = c.compare(CompareOp::Ne, tag, zero);
                    let (static_len, heap_len, join) = (c.block(&[]), c.block(&[]), c.block(&[u]));
                    c.branch(static_data, static_len, heap_len);
                    c.start(static_len);
                    let at = c.word_field_addr(from, 2, PlaceTy::Value(u));
                    let len = c.read_at(at, u);
                    c.jump(join, &[len]);
                    c.start(heap_len);
                    let len = c.binary(BinaryOp::Shr, meta, one);
                    c.jump(join, &[len]);
                    c.start(join);
                    (&byte, c.params(join)[0])
                };
                let zero = c.constant(0);
                let empty = c.compare(CompareOp::Eq, len, zero);
                let (none, some) = (c.block(&[]), c.block(&[]));
                c.branch(empty, none, some);
                c.start(none);
                if is_frozen {
                    let null = c.value(data_ty);
                    c.inst(Inst::Const {
                        result: null,
                        bits: 0,
                    });
                    let d_at = c.word_field_addr(to, 0, PlaceTy::Value(data_ty));
                    c.store_at(d_at, null);
                    let meta = c.word_field_addr(to, 1, PlaceTy::Value(u));
                    c.store_at(meta, zero);
                    let cap = c.word_field_addr(to, 2, PlaceTy::Value(u));
                    c.store_at(cap, zero);
                } else {
                    c.inst(Inst::Carrier {
                        to,
                        kind: CarrierKind::Empty,
                    });
                }
                c.jump(done, &[]);
                c.start(some);
                let logical =
                    hirsel_core_layout::field_size(&self.module.types, &self.recipes, item).2;
                let logical = c.constant(logical);
                let units = c.mul(len, logical);
                self.clone_work(c, table::COPY, units, fail);
                if self.owns(item, &mut vec![]) {
                    self.clone_work(c, table::CLONE_ITEM, len, fail);
                }
                let charge = self.seq_charge(c, item, len);
                let kind = AllocKind::own(FieldTy::Seq(Box::new(item.clone())));
                let block =
                    alloc_kind(self.module, c, kind, charge, AllocSize::Capacity(len), fail);
                if is_frozen {
                    let blob_row = super::key_glue::blob_carrier_row_in(self.module);
                    if self.recipes.len() < self.module.types.len() {
                        hirsel_core_layout::extend(&self.module.types, &mut self.recipes)
                            .map_err(|_| "blob carrier recipe is not built")?;
                    }
                    let src_slot = SlotId(c.body.slots.len() as u32);
                    c.body.slots.push(PlaceTy::Declared(blob_row));
                    c.inst(Inst::StorageLive { slot: src_slot });
                    let src_addr = c.addr_at(
                        AddressBase::Slot(src_slot),
                        &[],
                        PlaceTy::Declared(blob_row),
                    );
                    c.inst(Inst::Carrier {
                        to: src_addr,
                        kind: CarrierKind::FrozenView { from },
                    });
                    let seq = FieldTy::Seq(Box::new(item.clone()));
                    let (dst_slot, dst_addr, _) = self.item_slot(c, &seq)?;
                    c.inst(Inst::Carrier {
                        to: dst_addr,
                        kind: CarrierKind::Block {
                            block,
                            len,
                            capacity: len,
                        },
                    });
                    let src_len = c.read_seq_word(src_addr, SeqWord::Len, u);
                    let in_bounds = c.compare(CompareOp::Le, len, src_len);
                    let (copy_ok, trap) = (c.block(&[]), c.block(&[]));
                    c.branch(in_bounds, copy_ok, trap);
                    c.start(trap);
                    c.end(Terminator::Unreachable);
                    c.start(copy_ok);
                    let src_bytes = c.sub_addr(
                        src_addr,
                        &[Step::Deref, Step::Byte(zero)],
                        PlaceTy::Value(Ty::Scalar(Scalar::U8)),
                    );
                    let dst_bytes = c.sub_addr(
                        dst_addr,
                        &[Step::Deref, Step::Byte(zero)],
                        PlaceTy::Value(Ty::Scalar(Scalar::U8)),
                    );
                    c.inst(Inst::Copy {
                        to: dst_bytes,
                        from: src_bytes,
                        len: CopyLen::Bytes(len),
                        transfer: Transfer::Plain,
                    });
                    let data = c.seq_word(dst_addr, SeqWord::Data, data_ty);
                    let block = c.take_at(data, data_ty);
                    c.inst(Inst::StorageDead { slot: dst_slot });
                    c.inst(Inst::StorageDead { slot: src_slot });
                    let d_at = c.word_field_addr(to, 0, PlaceTy::Value(data_ty));
                    c.store_at(d_at, block);
                    let meta = c.word_field_addr(to, 1, PlaceTy::Value(u));
                    let two = c.constant(2);
                    let length = c.mul(len, two);
                    c.store_at(meta, length);
                    let cap = c.word_field_addr(to, 2, PlaceTy::Value(u));
                    c.store_at(cap, len);
                } else if self.owns(item, &mut vec![]) {
                    c.inst(Inst::Carrier {
                        to,
                        kind: CarrierKind::Block {
                            block,
                            len: zero,
                            capacity: len,
                        },
                    });
                    self.push_clones(c, field, item, from, to, fail)?;
                } else {
                    c.inst(Inst::Carrier {
                        to,
                        kind: CarrierKind::Block {
                            block,
                            len,
                            capacity: len,
                        },
                    });
                    let src_len = c.read_seq_word(from, SeqWord::Len, u);
                    let in_bounds = c.compare(CompareOp::Le, len, src_len);
                    let (copy_ok, trap) = (c.block(&[]), c.block(&[]));
                    c.branch(in_bounds, copy_ok, trap);
                    c.start(trap);
                    c.end(Terminator::Unreachable);
                    c.start(copy_ok);
                    let place = field_place_ty(self.module, &mut self.recipes, item)?;
                    let src = c.sub_addr(from, &[Step::Deref, Step::Index(zero)], place);
                    let dst = c.sub_addr(to, &[Step::Deref, Step::Index(zero)], place);
                    c.inst(Inst::Copy {
                        to: dst,
                        from: src,
                        len: CopyLen::Elements(len),
                        transfer: Transfer::Lend,
                    });
                }
                c.jump(done, &[]);
                c.start(done);
            }
            FieldTy::Columns(row) if self.owns(row, &mut vec![]) => {
                return Err("a clone of a Columns whose rows own storage is not built");
            }
            FieldTy::Columns(row) => {
                let u = Ty::Scalar(Scalar::U64);
                let len = c.read_seq_word(from, SeqWord::Len, u);
                let zero = c.constant(0);
                let empty = c.compare(CompareOp::Eq, len, zero);
                let (none, some, done) = (c.block(&[]), c.block(&[]), c.block(&[]));
                c.branch(empty, none, some);
                c.start(none);
                c.inst(Inst::Carrier {
                    to,
                    kind: CarrierKind::Empty,
                });
                c.jump(done, &[]);
                c.start(some);
                let cols: Vec<FieldTy> = hirsel_core_layout::columns(&self.module.types, row)
                    .into_iter()
                    .cloned()
                    .collect();
                let logical =
                    hirsel_core_layout::field_size(&self.module.types, &self.recipes, row).2;
                let logical = c.constant(logical);
                let units = c.mul(len, logical);
                self.clone_work(c, table::COPY, units, fail);
                let charge = self.seq_charge(c, row, len);
                let kind = AllocKind::own(field.clone());
                let block =
                    alloc_kind(self.module, c, kind, charge, AllocSize::Capacity(len), fail);
                c.inst(Inst::Carrier {
                    to,
                    kind: CarrierKind::Block {
                        block,
                        len,
                        capacity: len,
                    },
                });
                for (k, col) in cols.iter().enumerate() {
                    let place = field_place_ty(self.module, &mut self.recipes, col)?;
                    let source = c.sub_addr(
                        from,
                        &[Step::Deref, Step::Field(k as u32), Step::Index(zero)],
                        place,
                    );
                    let target = c.sub_addr(
                        to,
                        &[Step::Deref, Step::Field(k as u32), Step::Index(zero)],
                        place,
                    );
                    c.inst(Inst::Copy {
                        to: target,
                        from: source,
                        len: CopyLen::Elements(len),
                        transfer: Transfer::Plain,
                    });
                }
                c.jump(done, &[]);
                c.start(done);
            }
            FieldTy::Array(item, n) => {
                self.each(c, item, from, to, *n, fail)?;
            }
            FieldTy::Map(..) => return Err("a clone of a Map is not built"),
            FieldTy::OwnFn(_) => return Err("a clone of an owning closure is not built"),
            _ => {}
        }
        Ok(())
    }
    fn item_slot(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
    ) -> Result<(SlotId, AddressId, AddressId), &'static str> {
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let row = match place {
            PlaceTy::Declared(t) => t,
            PlaceTy::Value(_) => seq_wrapper_row(self.module, &mut self.recipes, item)?,
        };
        let slot = SlotId(c.body.slots.len() as u32);
        c.body.slots.push(PlaceTy::Declared(row));
        c.inst(Inst::StorageLive { slot });
        let whole = c.addr_at(AddressBase::Slot(slot), &[], PlaceTy::Declared(row));
        let inner = if place == PlaceTy::Declared(row) {
            whole
        } else {
            c.sub_addr(whole, &[Step::Field(0)], place)
        };
        Ok((slot, whole, inner))
    }
    fn fills(&self, item: &FieldTy) -> bool {
        match item {
            FieldTy::Seq(_) => !hirsel_core_layout::storage_free(&self.module.types, item),
            FieldTy::Inline(_)
            | FieldTy::Box(_)
            | FieldTy::Rc(_)
            | FieldTy::Arc(_)
            | FieldTy::FrozenBytes
            | FieldTy::Columns(_) => true,
            _ => false,
        }
    }
    fn push_clones(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        item: &FieldTy,
        from: AddressId,
        to: AddressId,
        undo: BlockId,
    ) -> Result<(), &'static str> {
        let u = Ty::Scalar(Scalar::U64);
        let zero = c.constant(0);
        let head = c.block(&[u]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let len_from = c.read_seq_word(from, SeqWord::Len, u);
        let on = c.compare(CompareOp::Lt, i, len_from);
        c.branch(on, body, done);
        c.start(body);
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let x_raw = c.sub_addr(from, &[Step::Deref, Step::Index(i)], place);
        let x_ptr = c.pointer_of(self.module, x_raw);
        let x = c.address(x_ptr, place);
        let (slot, whole, y) = self.item_slot(c, item)?;
        if !self.fills(item) && !matches!(item, FieldTy::Array(..)) {
            copy_addr(c, y, x);
        }
        let fail = c.block(&[]);
        self.clone_field(c, item, x, y, fail)?;
        let len_to = c.read_seq_word(to, SeqWord::Len, u);
        let cap_to = c.read_seq_word(to, SeqWord::Cap, u);
        let room = c.compare(CompareOp::Lt, len_to, cap_to);
        let (push, full) = (c.block(&[]), c.block(&[]));
        c.branch(room, push, full);
        c.start(full);
        c.end(Terminator::Unreachable);
        c.start(push);
        c.inst(Inst::SeqPush {
            carrier: to,
            from: whole,
        });
        c.inst(Inst::StorageDead { slot });
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(fail);
        c.inst(Inst::StorageDead { slot });
        self.drop_field(c, field, to)?;
        c.jump(undo, &[]);
        c.start(done);
        Ok(())
    }
    fn each(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        from: AddressId,
        to: AddressId,
        n: u64,
        undo: BlockId,
    ) -> Result<(), &'static str> {
        let u = Ty::Scalar(Scalar::U64);
        let zero = c.constant(0);
        let head = c.block(&[u]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let len = c.constant(n);
        let on = c.compare(CompareOp::Lt, i, len);
        c.branch(on, body, done);
        c.start(body);
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let x = c.sub_addr(from, &[Step::Index(i)], place);
        let y = c.sub_addr(to, &[Step::Index(i)], place);
        if !self.fills(item) && !matches!(item, FieldTy::Array(..)) {
            copy_addr(c, y, x);
        }
        let fail = c.block(&[]);
        self.clone_field(c, item, x, y, fail)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(fail);
        self.drop_items(c, item, to, &[], n, i)?;
        c.jump(undo, &[]);
        c.start(done);
        Ok(())
    }
    fn call_checked(
        &self,
        c: &mut Code,
        f: FuncId,
        from: AddressId,
        to: AddressId,
        fail: BlockId,
        block: Option<(ValueId, u64)>,
    ) {
        let signature = self.module.functions[f.index()].signature;
        let fail = match block {
            None => fail,
            Some((block, charge)) => {
                let undo = c.block(&[]);
                let here = detour(c);
                c.start(undo);
                let charge = c.constant(charge);
                c.inst(Inst::Free { block, charge });
                c.jump(fail, &[]);
                c.start(here);
                undo
            }
        };
        let args = PoolRange::push(
            &mut c.body.pools.args,
            [Arg::Address(from), Arg::Address(to)],
        );
        let results = PoolRange::push(&mut c.body.pools.values, []);
        let call = CallId(c.body.calls.len() as u32);
        c.body.calls.push(CallSite {
            callee: Callee::Direct(f),
            signature,
            args,
            results,
            fail: Some(fail),
            cold: false,
        });
        c.inst(Inst::Call { call });
    }
}

fn counted(field: &FieldTy) -> hirsel_core_ir::Counted {
    match field {
        FieldTy::Arc(_) => hirsel_core_ir::Counted::Arc,
        _ => hirsel_core_ir::Counted::Rc,
    }
}
fn round8(n: u64) -> u64 {
    n.div_ceil(8) * 8
}
fn round8_value(c: &mut Code, bytes: ValueId) -> ValueId {
    let seven = c.constant(7);
    let up = c.binary(BinaryOp::Add, bytes, seven);
    let mask = c.constant(!7);
    c.binary(BinaryOp::BitAnd, up, mask)
}
fn detour(c: &mut Code) -> BlockId {
    let here = c.block(&[]);
    c.jump(here, &[]);
    here
}
fn ret(c: &mut Code, values: &[ValueId]) {
    let returns = PoolRange::push(&mut c.body.pools.values, values.iter().copied());
    c.end(Terminator::Return(returns));
}
fn copy_addr(c: &mut Code, to: AddressId, from: AddressId) {
    c.inst(Inst::Copy {
        to,
        from,
        len: CopyLen::Whole,
        transfer: Transfer::Lend,
    });
}
fn alloc_result_ty(module: &mut Module, kind: &AllocKind) -> Ty {
    match kind {
        AllocKind::Own { edge } => match edge.as_ref() {
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => {
                storage_ptr(module, (**edge).clone())
            }
            other => node_ptr(module, other.clone()),
        },
        AllocKind::Region => byte_storage_ptr(module),
        AllocKind::Resource { ty, .. } => node_ptr(module, FieldTy::Inline(*ty)),
        AllocKind::Environment { ty } => {
            super::key_glue::ptr_ty(module, Pointee::Env(TypeId(ty.0)))
        }
    }
}
fn alloc_kind(
    module: &mut Module,
    c: &mut Code,
    kind: AllocKind,
    charge: ValueId,
    size: AllocSize,
    fail: BlockId,
) -> ValueId {
    let ty = alloc_result_ty(module, &kind);
    let result = c.value(ty);
    let available = c.value(Ty::Scalar(Scalar::U64));
    c.inst(Inst::Alloc {
        result,
        available,
        region_entry: None,
        kind,
        place: AllocPlace::Current,
        charge,
        overflow: None,
        size,
        align: 8,
    });
    let null = c.value(ty);
    c.inst(Inst::Const {
        result: null,
        bits: 0,
    });
    let admitted = c.compare(CompareOp::Ne, result, null);
    let (yes, no) = (c.block(&[]), c.block(&[]));
    c.branch(admitted, yes, no);
    c.start(no);
    c.end(Terminator::Raise {
        cause: hirsel_core_ir::RaiseCause::Capacity {
            requested: charge,
            available,
        },
        cleanup: Some(fail),
    });
    c.start(yes);
    result
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    fn clone_part(
        &mut self,
        mut part: TyId,
        u: TyId,
        mut at: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        loop {
            if part == u {
                return Some(at);
            }
            let TyKind::Adt(d, xs) = self.t.kind(part).clone() else {
                break;
            };
            let role = self.p.decls[d.index()].role;
            let inner_ty = self.bare(xs[0]);
            let inner_row = self.e.type_row(self.p, &mut self.t, inner_ty)?;
            let inner_ref = TypeRef(inner_row.0);
            let (edge, counted) = match role {
                Some(Role::Box) => (FieldTy::Box(inner_ref), false),
                Some(Role::Rc) => (FieldTy::Rc(inner_ref), true),
                Some(Role::Arc) => (FieldTy::Arc(inner_ref), true),
                Some(Role::Shared) => (FieldTy::Shared(inner_ref), true),
                _ => break,
            };
            let node_ty = self.e.node_ptr(edge);
            let holder = self.address(AddressBase::Value(at), &[], PlaceTy::Value(node_ty), n);
            let block = self.read_bits(holder, node_ty, n);
            let payload = if counted {
                self.address(
                    AddressBase::Value(block),
                    &[Step::Field(1)],
                    PlaceTy::Declared(inner_row),
                    n,
                )
            } else {
                self.address(
                    AddressBase::Value(block),
                    &[],
                    PlaceTy::Declared(inner_row),
                    n,
                )
            };
            at = self.pointer(payload, n);
            part = inner_ty;
        }
        unreachable!("MEM-17 matches a clone to its expected type before lowering")
    }
    pub(super) fn clone_value(
        &mut self,
        x: TyId,
        v: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let x = self.bare(x);
        let u = self.bare(result);
        let rep = self.rep_at(result, n)?;
        let size = self.layout_size(u, true, n)?;
        self.charge_work(table::COPY, size, n)?;
        let rid = match rep {
            Rep::None => return None,
            Rep::Scalar(_) if x == u => return Some(v),
            Rep::Scalar(ty) => {
                let at = self.clone_part(x, u, v, n)?;
                let from = self.address(AddressBase::Value(at), &[], PlaceTy::Value(ty), n);
                return Some(self.read_bits(from, ty, n));
            }
            Rep::Place(id) => id,
        };
        let at = self.clone_part(x, u, v, n)?;
        let (id, function, _) = self.key_function(KeyOp::Clone, u, n)?;
        let slot = self.new_slot(PlaceTy::Declared(rid), n);
        let mut_ty = scalar_abi::mut_place(&self.e.module.types, rid);
        let to = if mut_ty == PlaceTy::Declared(rid) {
            slot
        } else {
            self.address(AddressBase::Address(slot), &[], mut_ty, n)
        };
        let from = self.address(AddressBase::Value(at), &[], PlaceTy::Declared(id), n);
        let signature = self.e.source_signature(function);
        let fail = self.fail_to(n);
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [Arg::Address(from), Arg::Address(to)],
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Direct(function),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        if !self.live() {
            return None;
        }
        let value = Some(self.pointer(slot, n));
        self.temp(result, value);
        value
    }
}

#[cfg(test)]
mod kernel_clone_tests;
