//! Structural equality for user comparisons and precharged index probes.
use super::*;

impl Derive<'_> {
    pub(super) fn equal_type(
        &mut self,
        c: &mut Code,
        op: KeyOp,
        ty: TypeId,
        a: ValueId,
        b: ValueId,
        no: BlockId,
    ) -> Result<(), &'static str> {
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => {
                for (i, f) in fs.into_iter().enumerate() {
                    let x =
                        c.field_addr(self.module, &mut self.recipes, a, ty, None, i as u32, &f.ty)?;
                    let y =
                        c.field_addr(self.module, &mut self.recipes, b, ty, None, i as u32, &f.ty)?;
                    self.equal_field(c, op, &f.ty, x, y, no)?;
                }
            }
            ShapeBody::Variant(cs) => {
                let mut tags = vec![];
                for p in [a, b] {
                    let at = c.address(p, PlaceTy::Declared(ty));
                    let tag = c.value(Ty::Scalar(Scalar::U32));
                    c.inst(Inst::Case {
                        result: tag,
                        address: at,
                    });
                    tags.push(tag);
                }
                let on = c.compare(CompareOp::Eq, tags[0], tags[1]);
                c.require(on, no);
                let done = c.block(&[]);
                let mut arms = vec![];
                for (i, _) in cs.iter().enumerate() {
                    let target = c.block(&[]);
                    arms.push(hirsel_core_ir::SwitchArm {
                        value: i as u64,
                        edge: c.edge(target, &[]),
                    });
                }
                let otherwise = arms.last().unwrap().edge;
                let arms_range = PoolRange::push(
                    &mut c.body.pools.arms,
                    arms[..arms.len() - 1].iter().copied(),
                );
                c.end(Terminator::Switch {
                    value: tags[0],
                    arms: arms_range,
                    otherwise,
                });
                for (i, case) in cs.into_iter().enumerate() {
                    c.start(c.body.edges[arms[i].edge.index()].target);
                    for (j, f) in case.fields.into_iter().enumerate() {
                        let x = c.field_addr(
                            self.module,
                            &mut self.recipes,
                            a,
                            ty,
                            Some(i as u32),
                            j as u32,
                            &f.ty,
                        )?;
                        let y = c.field_addr(
                            self.module,
                            &mut self.recipes,
                            b,
                            ty,
                            Some(i as u32),
                            j as u32,
                            &f.ty,
                        )?;
                        self.equal_field(c, op, &f.ty, x, y, no)?;
                    }
                    c.jump(done, &[]);
                }
                c.start(done);
            }
        }
        Ok(())
    }
    pub(super) fn equal_field(
        &mut self,
        c: &mut Code,
        op: KeyOp,
        field: &FieldTy,
        a: AddressId,
        b: AddressId,
        no: BlockId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let x = c.read_at(a, Ty::Scalar(*s));
                let y = c.read_at(b, Ty::Scalar(*s));
                let on = c.compare(CompareOp::Eq, x, y);
                c.require(on, no);
            }
            FieldTy::Descriptor(g) => {
                let ty = ptr_ty(self.module, Pointee::Descriptor(SigId(g.0)));
                let x = c.read_at(a, ty);
                let y = c.read_at(b, ty);
                let on = c.compare(CompareOp::Eq, x, y);
                c.require(on, no);
            }
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), op)?;
                let on = self.call(c, f, &[Arg::Address(a), Arg::Address(b)]);
                c.require(on, no);
            }
            FieldTy::Seq(item) if **item == FieldTy::Scalar(Scalar::U8) => {
                let data_ty = byte_storage_ptr(self.module);
                let mut args = vec![];
                for p in [a, b] {
                    args.push(c.read_seq_word(p, SeqWord::Data, data_ty));
                    args.push(c.read_seq_word(p, SeqWord::Len, Ty::Scalar(Scalar::U64)));
                }
                let ord = self.runtime(c, RtOp::CompareBytes, &args).unwrap();
                let zero = c.value(Ty::Scalar(Scalar::I8));
                c.inst(Inst::Const {
                    result: zero,
                    bits: 0,
                });
                let on = c.compare(CompareOp::Eq, ord, zero);
                c.require(on, no);
            }
            FieldTy::Seq(item) => {
                let data_ty = storage_ptr(self.module, field.clone());
                let x = c.read_seq_word(a, SeqWord::Data, data_ty);
                let y = c.read_seq_word(b, SeqWord::Data, data_ty);
                let len = c.read_seq_word(a, SeqWord::Len, Ty::Scalar(Scalar::U64));
                let other = c.read_seq_word(b, SeqWord::Len, Ty::Scalar(Scalar::U64));
                let on = c.compare(CompareOp::Eq, len, other);
                c.require(on, no);
                self.equal_sequence(
                    c,
                    op,
                    item,
                    AddressBase::Value(x),
                    AddressBase::Value(y),
                    len,
                    no,
                )?;
            }
            FieldTy::Array(item, len) => {
                let len = c.constant(*len);
                self.equal_sequence(
                    c,
                    op,
                    item,
                    AddressBase::Address(a),
                    AddressBase::Address(b),
                    len,
                    no,
                )?;
            }
            FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                let nty = node_ptr(self.module, field.clone());
                let nx = c.read_at(a, nty);
                let ny = c.read_at(b, nty);
                let x = c.node_payload(nx, field, TypeId(t.0));
                let y = c.node_payload(ny, field, TypeId(t.0));
                let f = self.function(TypeId(t.0), op)?;
                let on = self.call(c, f, &[Arg::Address(x), Arg::Address(y)]);
                c.require(on, no);
            }
            FieldTy::RegionRef(t) => {
                let nty = node_ptr(self.module, FieldTy::Inline(*t));
                let x = c.read_at(a, nty);
                let y = c.read_at(b, nty);
                self.equal_type(c, op, TypeId(t.0), x, y, no)?;
            }
            FieldTy::View(inner) => self.equal_field(c, op, inner, a, b, no)?,
            // Two located values are equal when their packed encodings order equal
            // (FORM #63, #65); the locators' addresses never matter.
            FieldTy::Locator(target) => {
                let different = c.block(&[Ty::Scalar(Scalar::I8)]);
                self.order_located(c, target, a, b, different)?;
                let same = c.block(&[]);
                c.jump(same, &[]);
                c.start(different);
                c.jump(no, &[]);
                c.start(same);
            }
            _ => return Err("comparison of this key recipe is not built"),
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn equal_sequence(
        &mut self,
        c: &mut Code,
        op: KeyOp,
        item: &FieldTy,
        a: AddressBase,
        b: AddressBase,
        len: ValueId,
        no: BlockId,
    ) -> Result<(), &'static str> {
        let zero = c.constant(0);
        let head = c.block(&[Ty::Scalar(Scalar::U64)]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let on = c.compare(CompareOp::Lt, i, len);
        c.branch(on, body, done);
        c.start(body);
        let stride = c.field_size(item);
        let offset = c.mul(i, stride);
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let x = c.byte_addr(a, offset, place);
        let y = c.byte_addr(b, offset, place);
        self.equal_field(c, op, item, x, y, no)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(done);
        Ok(())
    }
}
