//! Concrete scalar lowering shared by direct operations and checked template sites.
use super::*;
use numeric_glue::{NumericOp, Shift};

pub(super) struct Code<'a> {
    pub body: &'a mut Body,
    pub open: &'a mut Vec<Inst>,
    pub anchors: &'a mut Vec<Option<Anchor>>,
    pub current: BlockId,
    pub anchor: Option<Anchor>,
    pub fail: Option<BlockId>,
}

#[derive(Clone, Copy)]
pub(super) enum Output {
    Value(ValueId),
    Place(AddressId, TypeId),
}

impl Code<'_> {
    fn emit(&mut self, i: Inst) {
        self.open.push(i);
        self.anchors.push(self.anchor);
    }
    fn value(&mut self, ty: Ty) -> ValueId {
        let id = ValueId(self.body.values.len() as u32);
        self.body.values.push(ty);
        id
    }
    fn block(&mut self, params: &[ValueId]) -> BlockId {
        let params = PoolRange::push(&mut self.body.pools.values, params.iter().copied());
        let id = BlockId(self.body.blocks.len() as u32);
        self.body.blocks.push(Block {
            params,
            insts: PoolRange::EMPTY,
            decision: false,
            anchor: self.anchor,
        });
        self.body.terminators.push(Terminator::Unreachable);
        id
    }
    pub(super) fn end(&mut self, term: Terminator) {
        let b = &mut self.body.blocks[self.current.index()];
        b.insts = PoolRange::new(self.body.insts.len() as u32, self.open.len() as u32);
        b.anchor = self.anchor;
        b.decision = false;
        self.body.insts.append(self.open);
        self.body.inst_anchors.append(self.anchors);
        self.body.terminators[self.current.index()] = term;
    }
    fn edge(&mut self, target: BlockId, args: &[ValueId]) -> EdgeId {
        let args = PoolRange::push(&mut self.body.pools.values, args.iter().copied());
        let id = EdgeId(self.body.edges.len() as u32);
        self.body.edges.push(Edge {
            target,
            args,
            cold: false,
        });
        id
    }
    fn branch(&mut self, condition: ValueId, yes: BlockId, no: BlockId) {
        let yes = self.edge(yes, &[]);
        let no = self.edge(no, &[]);
        self.end(Terminator::Branch { condition, yes, no });
    }
    fn jump(&mut self, target: BlockId, args: &[ValueId]) {
        let edge = self.edge(target, args);
        self.end(Terminator::Jump(edge));
    }
    fn constant(&mut self, ty: Ty, bits: u64) -> ValueId {
        let result = self.value(ty);
        self.emit(Inst::Const { result, bits });
        result
    }
    fn compare(&mut self, op: CompareOp, left: ValueId, right: ValueId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::Bool));
        self.emit(Inst::Compare {
            result,
            op,
            left,
            right,
        });
        result
    }
    fn convert(&mut self, ty: Ty, mode: ConvertMode, operand: ValueId) -> ValueId {
        let result = self.value(ty);
        self.emit(Inst::Convert {
            result,
            flag: None,
            mode,
            operand,
        });
        result
    }
    fn field(&mut self, to: AddressId, steps: &[Step], ty: PlaceTy) -> AddressId {
        let address = AddressId(self.body.addresses.len() as u32);
        let steps = PoolRange::push(&mut self.body.pools.steps, steps.iter().copied());
        self.body.addresses.push(AddressInfo {
            base: AddressBase::Address(to),
            steps,
            ty,
        });
        self.emit(Inst::Address {
            address,
            fail: None,
        });
        address
    }
    fn set_case(&mut self, address: AddressId, case: u32) {
        self.emit(Inst::SetCase { address, case });
    }
    fn tie_key(&mut self, v: ValueId) -> ValueId {
        let (unsigned, signed) = if self.body.values[v.index()] == Ty::Scalar(Scalar::F32) {
            (Scalar::U32, Scalar::I32)
        } else {
            (Scalar::U64, Scalar::I64)
        };
        let bits = self.convert(Ty::Scalar(unsigned), ConvertMode::Reinterpret, v);
        self.convert(Ty::Scalar(signed), ConvertMode::Truncate, bits)
    }
    fn total_order(&mut self, dest: AddressId, a: ValueId, b: ValueId) {
        let less = self.block(&[]);
        let equal = self.block(&[]);
        let greater = self.block(&[]);
        let check_greater = self.block(&[]);
        let tie = self.block(&[]);
        let check_equal = self.block(&[]);
        let join = self.block(&[]);
        let lt = self.compare(CompareOp::Lt, a, b);
        self.branch(lt, less, check_greater);
        self.current = check_greater;
        let gt = self.compare(CompareOp::Gt, a, b);
        self.branch(gt, greater, tie);
        self.current = tie;
        let a = self.tie_key(a);
        let b = self.tie_key(b);
        let lt = self.compare(CompareOp::Lt, a, b);
        self.branch(lt, less, check_equal);
        self.current = check_equal;
        let eq = self.compare(CompareOp::Eq, a, b);
        self.branch(eq, equal, greater);
        for (block, case) in [(less, 0), (equal, 1), (greater, 2)] {
            self.current = block;
            self.set_case(dest, case);
            self.jump(join, &[]);
        }
        self.current = join;
    }
    pub(super) fn lower(
        &mut self,
        module: &Module,
        op: NumericOp,
        args: &[ValueId],
        out: Output,
        words: &[(Scalar, u64)],
    ) {
        if op == NumericOp::TotalOrder {
            let Output::Place(to, _) = out else {
                unreachable!("TotalOrder's signature defines a destination for its result variant")
            };
            self.total_order(to, args[0], args[1]);
            return;
        }
        let (result, payload) = match out {
            Output::Value(result) => (result, None),
            Output::Place(to, row) => {
                let case = if op == NumericOp::ToInt { 0 } else { 1 };
                let (s, steps) =
                    numeric_glue::payload(module, row, case).expect("checked numeric payload");
                (self.value(Ty::Scalar(s)), Some((to, row, case, steps)))
            }
        };
        let ty = self.body.values[result.index()];
        if op == NumericOp::Literal {
            let Ty::Scalar(s) = ty else {
                unreachable!(
                    "literal lowering selects a scalar result row before decoding the bits"
                )
            };
            let bits = words
                .iter()
                .find(|(tag, _)| *tag == s)
                .expect("checked literal width")
                .1;
            self.emit(Inst::Const { result, bits });
            return;
        }
        let a = args[0];
        let input = self.body.values[a.index()];
        let bool_ty = Ty::Scalar(Scalar::Bool);
        let u8_ty = Ty::Scalar(Scalar::U8);
        let u32_ty = Ty::Scalar(Scalar::U32);
        let mut conversion_status = None;
        let success = match op {
            NumericOp::Binary(op) => {
                self.emit(Inst::Binary {
                    result,
                    op,
                    left: a,
                    right: args[1],
                    fail: op.can_fail(input).then_some(self.fail).flatten(),
                });
                None
            }
            NumericOp::Unary(op) => {
                self.emit(Inst::Unary {
                    result,
                    op,
                    operand: a,
                    fail: None,
                });
                None
            }
            NumericOp::Compare(op) => {
                self.emit(Inst::Compare {
                    result,
                    op,
                    left: a,
                    right: args[1],
                });
                None
            }
            NumericOp::ScalarUnary(op) => {
                self.emit(Inst::ScalarUnary {
                    result,
                    op,
                    operand: a,
                });
                None
            }
            NumericOp::MulAdd => {
                self.emit(Inst::MulAdd {
                    result,
                    left: a,
                    right: args[1],
                    addend: args[2],
                });
                None
            }
            NumericOp::FloatBits => {
                let (mode, operand) = if input == Ty::Scalar(Scalar::F32) {
                    (
                        ConvertMode::Widen,
                        self.convert(u32_ty, ConvertMode::Reinterpret, a),
                    )
                } else {
                    (ConvertMode::Reinterpret, a)
                };
                self.emit(Inst::Convert {
                    result,
                    flag: None,
                    mode,
                    operand,
                });
                None
            }
            NumericOp::Convert(mode) => {
                self.emit(Inst::Convert {
                    result,
                    flag: None,
                    mode,
                    operand: a,
                });
                None
            }
            NumericOp::Arithmetic(mode, op) => {
                let flag = (mode == ArithMode::Checked).then(|| self.value(bool_ty));
                self.emit(Inst::IntArith {
                    result,
                    flag,
                    mode,
                    op,
                    left: a,
                    right: args[1],
                });
                flag.map(|operand| {
                    let ok = self.value(bool_ty);
                    self.emit(Inst::Unary {
                        result: ok,
                        op: UnaryOp::Not,
                        operand,
                        fail: None,
                    });
                    ok
                })
            }
            NumericOp::Narrow | NumericOp::TryNarrow => {
                let flag = self.value(bool_ty);
                self.emit(Inst::Convert {
                    result,
                    flag: Some(flag),
                    mode: ConvertMode::TryNarrow,
                    operand: a,
                });
                Some(flag)
            }
            NumericOp::ToInt => {
                let flag = self.value(u8_ty);
                self.emit(Inst::Convert {
                    result,
                    flag: Some(flag),
                    mode: ConvertMode::FloatToInt,
                    operand: a,
                });
                let zero = self.constant(u8_ty, 0);
                conversion_status = Some(flag);
                Some(self.compare(CompareOp::Eq, flag, zero))
            }
            NumericOp::WrappingNeg => {
                let zero = self.constant(input, 0);
                self.emit(Inst::IntArith {
                    result,
                    flag: None,
                    mode: ArithMode::Wrapping,
                    op: ArithOp::Sub,
                    left: zero,
                    right: a,
                });
                None
            }
            NumericOp::IntegerAbs => {
                let (signed, _) = input.int().unwrap();
                if signed {
                    let zero = self.constant(input, 0);
                    let neg = self.compare(CompareOp::Lt, a, zero);
                    let arm = self.block(&[]);
                    let join = self.block(&[result]);
                    let yes = self.edge(arm, &[]);
                    let no = self.edge(join, &[a]);
                    self.end(Terminator::Branch {
                        condition: neg,
                        yes,
                        no,
                    });
                    self.current = arm;
                    let abs = self.value(input);
                    self.emit(Inst::Unary {
                        result: abs,
                        op: UnaryOp::Neg,
                        operand: a,
                        fail: self.fail,
                    });
                    self.jump(join, &[abs]);
                    self.current = join;
                } else {
                    self.emit(Inst::Convert {
                        result,
                        flag: None,
                        mode: ConvertMode::Widen,
                        operand: a,
                    });
                }
                None
            }
            NumericOp::Shift(shift) => {
                let (_, w) = input.int().unwrap();
                let count = if shift == Shift::RotateRight {
                    let zero = self.constant(u32_ty, 0);
                    let count = self.value(u32_ty);
                    self.emit(Inst::IntArith {
                        result: count,
                        flag: None,
                        mode: ArithMode::Wrapping,
                        op: ArithOp::Sub,
                        left: zero,
                        right: args[1],
                    });
                    count
                } else {
                    args[1]
                };
                let mask = self.constant(u32_ty, u64::from(w - 1));
                let masked = self.value(u32_ty);
                self.emit(Inst::Binary {
                    result: masked,
                    op: BinaryOp::BitAnd,
                    left: count,
                    right: mask,
                    fail: None,
                });
                let count = self.convert(
                    input,
                    if w <= 32 {
                        ConvertMode::Truncate
                    } else {
                        ConvertMode::Widen
                    },
                    masked,
                );
                let op = if shift == Shift::Left {
                    BinaryOp::Shl
                } else {
                    BinaryOp::Rotl
                };
                self.emit(Inst::Binary {
                    result,
                    op,
                    left: a,
                    right: count,
                    fail: op.can_fail(input).then_some(self.fail).flatten(),
                });
                None
            }
            NumericOp::Count(op) => {
                let (signed, w) = input.int().unwrap();
                let count = self.value(input);
                self.emit(Inst::ScalarUnary {
                    result: count,
                    op,
                    operand: a,
                });
                let count = if signed {
                    let unsigned = match w {
                        8 => Scalar::U8,
                        16 => Scalar::U16,
                        32 => Scalar::U32,
                        _ => Scalar::U64,
                    };
                    self.convert(Ty::Scalar(unsigned), ConvertMode::Truncate, count)
                } else {
                    count
                };
                self.emit(Inst::Convert {
                    result,
                    flag: None,
                    mode: if w > 32 {
                        ConvertMode::Truncate
                    } else {
                        ConvertMode::Widen
                    },
                    operand: count,
                });
                None
            }
            NumericOp::Literal | NumericOp::TotalOrder => unreachable!(
                "literal and total-order operations were handled before scalar instruction selection"
            ),
        };
        let Some(ok) = success else { return };
        let yes = self.block(&[]);
        let no = self.block(&[]);
        self.branch(ok, yes, no);
        if let Some((to, row, case, steps)) = payload {
            let join = self.block(&[]);
            self.current = yes;
            self.set_case(to, case);
            let at = self.field(to, &steps, PlaceTy::Value(ty));
            self.emit(Inst::Store {
                address: at,
                value: result,
            });
            self.jump(join, &[]);
            self.current = no;
            self.set_case(to, 1 - case);
            if let Some(status) = conversion_status {
                let error = numeric_glue::error_row(module, row).expect("checked FloatError row");
                let at = self.field(
                    to,
                    &[Step::CaseField { case: 1, field: 0 }],
                    PlaceTy::Declared(error),
                );
                let one = self.constant(u8_ty, 1);
                let nan = self.compare(CompareOp::Eq, status, one);
                let nan_block = self.block(&[]);
                let range_block = self.block(&[]);
                self.branch(nan, nan_block, range_block);
                self.current = nan_block;
                self.set_case(at, 0);
                self.jump(join, &[]);
                self.current = range_block;
                self.set_case(at, 1);
            }
            self.jump(join, &[]);
            self.current = join;
        } else {
            self.current = no;
            let max = self.constant(u8_ty, 255);
            let one = self.constant(u8_ty, 1);
            let unused = self.value(u8_ty);
            self.emit(Inst::Binary {
                result: unused,
                op: BinaryOp::Add,
                left: max,
                right: one,
                fail: self.fail,
            });
            self.end(Terminator::Unreachable);
            self.current = yes;
        }
    }
}
