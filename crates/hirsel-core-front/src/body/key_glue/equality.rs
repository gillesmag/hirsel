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
                    let x = c.field_pointer(self.module, a, ty, None, i as u32);
                    let y = c.field_pointer(self.module, b, ty, None, i as u32);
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
                        let x = c.field_pointer(self.module, a, ty, Some(i as u32), j as u32);
                        let y = c.field_pointer(self.module, b, ty, Some(i as u32), j as u32);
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
        a: ValueId,
        b: ValueId,
        no: BlockId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let x = c.read(a, Ty::Scalar(*s));
                let y = c.read(b, Ty::Scalar(*s));
                let on = c.compare(CompareOp::Eq, x, y);
                c.require(on, no);
            }
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), op)?;
                let a = c.address(a, PlaceTy::Declared(TypeId(t.0)));
                let b = c.address(b, PlaceTy::Declared(TypeId(t.0)));
                let on = self.call(c, f, &[Arg::Address(a), Arg::Address(b)]);
                c.require(on, no);
            }
            FieldTy::Seq(item) if **item == FieldTy::Scalar(Scalar::U8) => {
                let mut args = vec![];
                for p in [a, b] {
                    args.push(c.read(p, Ty::Ptr));
                    let at = c.offset(p, 8);
                    args.push(c.read(at, Ty::Scalar(Scalar::U64)));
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
                let x = c.read(a, Ty::Ptr);
                let y = c.read(b, Ty::Ptr);
                let at = c.offset(a, 8);
                let len = c.read(at, Ty::Scalar(Scalar::U64));
                let at = c.offset(b, 8);
                let other = c.read(at, Ty::Scalar(Scalar::U64));
                let on = c.compare(CompareOp::Eq, len, other);
                c.require(on, no);
                self.equal_sequence(c, op, item, x, y, len, no)?;
            }
            FieldTy::Array(item, len) => {
                let len = c.constant(*len);
                self.equal_sequence(c, op, item, a, b, len, no)?;
            }
            FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                let mut x = c.read(a, Ty::Ptr);
                let mut y = c.read(b, Ty::Ptr);
                if !matches!(field, FieldTy::Box(_)) {
                    x = c.offset(x, 8);
                    y = c.offset(y, 8);
                }
                let f = self.function(TypeId(t.0), op)?;
                let x = c.address(x, PlaceTy::Declared(TypeId(t.0)));
                let y = c.address(y, PlaceTy::Declared(TypeId(t.0)));
                let on = self.call(c, f, &[Arg::Address(x), Arg::Address(y)]);
                c.require(on, no);
            }
            FieldTy::RegionRef(t) => {
                let x = c.read(a, Ty::Ptr);
                let y = c.read(b, Ty::Ptr);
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
        a: ValueId,
        b: ValueId,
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
        let x = c.offset_value(a, offset);
        let y = c.offset_value(b, offset);
        self.equal_field(c, op, item, x, y, no)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(done);
        Ok(())
    }
}
