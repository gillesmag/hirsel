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
                let count = if is_seq_index_row(&self.module.types[ty.index()]) {
                    1
                } else {
                    fs.len()
                };
                for (i, f) in fs.into_iter().take(count).enumerate() {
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
                    let at = c.payload_addr(self.module, p, ty);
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
                    let mut pairs = Vec::with_capacity(case.fields.len());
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
                        pairs.push((f.ty, x, y));
                    }
                    for (fty, x, y) in pairs {
                        self.equal_field(c, op, &fty, x, y, no)?;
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
                let len = c.read_seq_word(a, SeqWord::Len, Ty::Scalar(Scalar::U64));
                let other = c.read_seq_word(b, SeqWord::Len, Ty::Scalar(Scalar::U64));
                let on = c.compare(CompareOp::Eq, len, other);
                c.require(on, no);
                self.equal_sequence(c, op, item, a, b, true, None, no)?;
            }
            FieldTy::Array(item, len) => {
                self.equal_sequence(c, op, item, a, b, false, Some(*len), no)?;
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
                let x = c.pointer_of(self.module, a);
                let y = c.pointer_of(self.module, b);
                self.equal_type(c, op, TypeId(t.0), x, y, no)?;
            }
            FieldTy::View(inner) | FieldTy::Mut(inner) => {
                self.equal_field(c, op, inner, a, b, no)?
            }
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
        a: AddressId,
        b: AddressId,
        is_seq: bool,
        fixed_len: Option<u64>,
        no: BlockId,
    ) -> Result<(), &'static str> {
        let u = Ty::Scalar(Scalar::U64);
        let zero = c.constant(0);
        let head = c.block(&[u]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let (x, y) = if is_seq {
            let la = c.read_seq_word(a, SeqWord::Len, u);
            let on_a = c.compare(CompareOp::Lt, i, la);
            let check_b = c.block(&[]);
            c.branch(on_a, check_b, done);
            c.start(check_b);
            let lb = c.read_seq_word(b, SeqWord::Len, u);
            let on_b = c.compare(CompareOp::Lt, i, lb);
            c.branch(on_b, body, done);
            c.start(body);
            let place = field_place_ty(self.module, &mut self.recipes, item)?;
            (
                c.sub_addr(a, &[Step::Deref, Step::Index(i)], place),
                c.sub_addr(b, &[Step::Deref, Step::Index(i)], place),
            )
        } else {
            let len = c.constant(fixed_len.unwrap());
            let on = c.compare(CompareOp::Lt, i, len);
            c.branch(on, body, done);
            c.start(body);
            let place = field_place_ty(self.module, &mut self.recipes, item)?;
            (
                c.sub_addr(a, &[Step::Index(i)], place),
                c.sub_addr(b, &[Step::Index(i)], place),
            )
        };
        self.equal_field(c, op, item, x, y, no)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(done);
        Ok(())
    }
}
