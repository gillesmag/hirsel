use super::*;

impl Derive<'_> {
    pub(super) fn pop_drops(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        at: AddressId,
    ) -> Result<(), &'static str> {
        let u = Ty::Scalar(Scalar::U64);
        let (head, body, done) = (c.block(&[]), c.block(&[]), c.block(&[]));
        c.jump(head, &[]);
        c.start(head);
        let len = c.read_seq_word(at, SeqWord::Len, u);
        let zero = c.constant(0);
        let more = c.compare(CompareOp::Lt, zero, len);
        c.branch(more, body, done);
        c.start(body);
        let (slot, whole, y) = self.item_slot(c, item)?;
        c.inst(Inst::SeqPop {
            carrier: at,
            to: whole,
        });
        self.drop_field(c, item, y)?;
        c.inst(Inst::StorageDead { slot });
        c.jump(head, &[]);
        c.start(done);
        Ok(())
    }
    pub(super) fn drop_items(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        at: AddressId,
        prefix: &[Step],
        n: u64,
        count: ValueId,
    ) -> Result<(), &'static str> {
        let u = Ty::Scalar(Scalar::U64);
        let head = c.block(&[u]);
        let step = c.block(&[]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[count]);
        c.start(head);
        let i = c.params(head)[0];
        let zero = c.constant(0);
        let on = c.compare(CompareOp::Gt, i, zero);
        c.branch(on, step, done);
        c.start(step);
        let one = c.constant(1);
        let j = c.binary(BinaryOp::Sub, i, one);
        let bound = c.constant(n);
        let ok = c.compare(CompareOp::Lt, j, bound);
        c.branch(ok, body, done);
        c.start(body);
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let mut steps = prefix.to_vec();
        steps.push(Step::Index(j));
        let p_raw = c.sub_addr(at, &steps, place);
        let p = if matches!(
            item,
            FieldTy::Box(_) | FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_)
        ) {
            p_raw
        } else {
            let p_ptr = c.pointer_of(self.module, p_raw);
            c.address(p_ptr, place)
        };
        self.drop_field(c, item, p)?;
        c.jump(head, &[j]);
        c.start(done);
        Ok(())
    }
    pub(super) fn drop_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        at: AddressId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Inline(t) => {
                c.inst(Inst::Drop {
                    address: at,
                    ty: TypeId(t.0),
                    fail: None,
                });
            }
            FieldTy::Box(t) => {
                let t = TypeId(t.0);
                let nty = node_ptr(self.module, field.clone());
                let block = c.take_at(at, nty);
                let address = c.address(block, PlaceTy::Declared(t));
                c.inst(Inst::Drop {
                    address,
                    ty: t,
                    fail: None,
                });
                let charge = c.constant(self.box_charge(t));
                c.inst(Inst::Free { block, charge });
            }
            FieldTy::Shared(t) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.take_at(at, nty);
                self.runtime(
                    c,
                    hirsel_core_ir::RtOp::SharedRelease { item: TypeId(t.0) },
                    &[node],
                );
            }
            FieldTy::Rc(t) | FieldTy::Arc(t) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.take_at(at, nty);
                c.inst(Inst::Release {
                    node,
                    kind: counted(field),
                    ty: TypeId(t.0),
                });
            }
            FieldTy::Seq(_) if hirsel_core_layout::storage_free(&self.module.types, field) => {}
            FieldTy::Seq(_) | FieldTy::FrozenBytes => {
                let is_frozen = matches!(field, FieldTy::FrozenBytes);
                let byte = FieldTy::Scalar(Scalar::U8);
                let item = if let FieldTy::Seq(item) = field {
                    &**item
                } else {
                    &byte
                };
                let u = Ty::Scalar(Scalar::U64);
                let data_ty = if is_frozen {
                    byte_storage_ptr(self.module)
                } else {
                    storage_ptr(self.module, field.clone())
                };
                let cap = if is_frozen {
                    let cp = c.word_field_addr(at, 2, PlaceTy::Value(u));
                    c.read_at(cp, u)
                } else {
                    c.read_seq_word(at, SeqWord::Cap, u)
                };
                let zero = c.constant(0);
                let held = c.compare(CompareOp::Ne, cap, zero);
                let (yes, done) = (c.block(&[]), c.block(&[]));
                c.branch(held, yes, done);
                c.start(yes);
                if self.owns(item, &mut vec![]) {
                    self.pop_drops(c, item, at)?;
                }
                let data = if is_frozen {
                    c.word_field_addr(at, 0, PlaceTy::Value(data_ty))
                } else {
                    c.seq_word(at, SeqWord::Data, data_ty)
                };
                let block = c.take_at(data, data_ty);
                let charge = self.seq_charge(c, item, cap);
                c.inst(Inst::Free { block, charge });
                c.jump(done, &[]);
                c.start(done);
            }
            FieldTy::Columns(row) if self.owns(row, &mut vec![]) => {
                return Err("a clone of a Columns whose rows own storage is not built");
            }
            FieldTy::Columns(row) => {
                let data_ty = storage_ptr(self.module, field.clone());
                let cap = c.read_seq_word(at, SeqWord::Cap, Ty::Scalar(Scalar::U64));
                let zero = c.constant(0);
                let held = c.compare(CompareOp::Ne, cap, zero);
                let (yes, done) = (c.block(&[]), c.block(&[]));
                c.branch(held, yes, done);
                c.start(yes);
                let data = c.seq_word(at, SeqWord::Data, data_ty);
                let block = c.take_at(data, data_ty);
                let charge = self.seq_charge(c, row, cap);
                c.inst(Inst::Free { block, charge });
                c.jump(done, &[]);
                c.start(done);
            }
            FieldTy::Array(item, n) => {
                let len = c.constant(*n);
                self.drop_items(c, item, at, &[], *n, len)?;
            }
            _ => {}
        }
        Ok(())
    }
}
