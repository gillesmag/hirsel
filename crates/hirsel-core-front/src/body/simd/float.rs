use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn float_call(
        &mut self,
        op: SimdCall,
        f: usize,
        n: NodeId,
        args: &[NodeId],
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        let expected = want.filter(|w| w.payload == 0).map(|w| w.ty);
        let packet = expected.and_then(|ty| self.vector_shape(ty));
        let hint = match op {
            SimdCall::Ternary(SimdTernaryOp::Select) => packet
                .and_then(Vector::float_mask)
                .map(|v| self.vector_type(v)),
            SimdCall::Ternary(_) | SimdCall::Shuffle => expected,
            _ => None,
        };
        let (input, a) = self.expr(args[0], hint.and_then(expect));
        if op == SimdCall::Value(SimdOp::FromInt) {
            let Some(out) = packet.filter(|v| !v.is_integer()) else {
                return self.simd_expected(n);
            };
            let array_item = match *self.t.kind(input) {
                TyKind::Vector(v) if SimdOp::FromInt.packet_result(v, packet).is_some() => None,
                TyKind::Array(item, len) if int_of(item).is_some() && len == out.lanes() => {
                    Some(item)
                }
                _ => {
                    return self.packet_refusal(
                        args[0],
                        "from_int requires integer lanes of the expected length",
                    );
                }
            };
            self.builtin_use(f, n);
            self.source_step(n);
            let ty = self.vector_type(out);
            let result = if let Some(item) = array_item {
                a.and_then(|ptr| self.packet_from_inline(ptr, item, out, n))
            } else {
                self.emit_simd(SimdOp::FromInt, ty, a, None, n)
            };
            return (ty, result);
        }
        let Some(shape) = self.require_vector(input, args[0]) else {
            return (ERROR, None);
        };
        let out = match op {
            SimdCall::Ternary(SimdTernaryOp::Select) => {
                let Some(Ty::Vector(shape)) = SimdOp::FromBits.packet_result(shape, None) else {
                    return self.packet_refusal(
                        args[0],
                        "select requires an unsigned mask with float lane width",
                    );
                };
                shape
            }
            SimdCall::Shuffle => shape,
            _ if !shape.is_integer() => shape,
            _ => return self.packet_refusal(args[0], "this operation requires float lanes"),
        };
        let ty = self.vector_type(out);
        let result_ty;
        let instruction = match op {
            SimdCall::Ternary(op) => {
                let (_, b) = self.expr(args[1], expect(ty));
                let (_, c) = self.expr(args[2], expect(ty));
                result_ty = ty;
                a.zip(b)
                    .zip(c)
                    .map(|((left, right), third)| Inst::SimdTernary {
                        result: self.value(Ty::Vector(out)),
                        op,
                        left,
                        right,
                        third,
                    })
            }
            SimdCall::Shuffle => {
                let (_, b) = self.expr(args[1], expect(ty));
                if self.kind(args[2]) != NodeKind::Array
                    || self.kids(args[2]).len() as u64 != out.lanes()
                {
                    return self
                        .packet_refusal(args[2], "shuffle requires one literal index per lane");
                }
                let mut lanes = Vec::new();
                for &index in self.kids(args[2]) {
                    let Some(i) = self.packet_index(index, 2 * out.lanes()) else {
                        return (ERROR, None);
                    };
                    lanes.push(i);
                }
                result_ty = ty;
                a.zip(b).map(|(left, right)| Inst::SimdShuffle {
                    result: self.value(Ty::Vector(out)),
                    left,
                    right,
                    lanes: hirsel_core_ir::LaneMap::new(&lanes).unwrap(),
                })
            }
            SimdCall::Extract => {
                let Some(index) = self.packet_index(args[1], out.lanes()) else {
                    return (ERROR, None);
                };
                result_ty = scalar(out.lane());
                a.map(|operand| Inst::SimdExtract {
                    result: self.value(Ty::Scalar(out.lane())),
                    operand,
                    index,
                })
            }
            SimdCall::ToInt => {
                let Some(ty) = expected else {
                    return self.packet_refusal(n,"to_int requires an expected Result of an Inline integer array and FloatError");
                };
                let item = self.packet_integer_result(ty, shape, n);
                let Some(item) = item else {
                    return self.packet_refusal(
                        n,
                        "to_int requires a matching Inline integer array and FloatError result",
                    );
                };
                self.builtin_use(f, n);
                self.source_step(n);
                return (
                    ty,
                    a.and_then(|v| self.packet_to_int(v, shape, item, ty, n)),
                );
            }
            _ => unreachable!(
                "floating SIMD dispatch has already selected the supported shape operations"
            ),
        };
        self.builtin_use(f, n);
        self.source_step(n);
        let result = instruction.filter(|_| self.live()).map(|i| {
            let result = match i {
                Inst::SimdTernary { result, .. }
                | Inst::SimdShuffle { result, .. }
                | Inst::SimdExtract { result, .. } => result,
                _ => unreachable!(
                    "this result extractor only receives the instructions constructed above"
                ),
            };
            self.inst(i, n);
            result
        });
        (result_ty, result)
    }

    fn packet_integer_result(&mut self, ty: TyId, shape: Vector, n: NodeId) -> Option<TyId> {
        let result = self.prelude("Result", n)?;
        let error = self.prelude("FloatError", n)?;
        let TyKind::Adt(d, parts) = self.t.kind(ty) else {
            return None;
        };
        let [array, err] = parts.as_slice() else {
            return None;
        };
        if *d != result || !matches!(self.t.kind(*err), TyKind::Adt(d,_) if *d == error) {
            return None;
        }
        let TyKind::Array(item, len) = *self.t.kind(*array) else {
            return None;
        };
        (int_of(item).is_some() && len == shape.lanes()).then_some(item)
    }

    fn packet_refusal(&mut self, n: NodeId, message: &'static str) -> (TyId, Option<ValueId>) {
        self.refuse("SEM-11", n, message);
        (ERROR, None)
    }

    fn packet_index(&mut self, n: NodeId, limit: u64) -> Option<u8> {
        if self.kind(n) == NodeKind::Literal && self.token_kind(n) == Some(TokenKind::Integer) {
            let (digits, suffix) = int_suffix(self.token_text(n));
            if suffix.is_none_or(|s| s == Scalar::U8)
                && let Some(i) = int_magnitude(digits)
                && i < u128::from(limit)
            {
                return Some(i as u8);
            }
        }
        self.refuse("SEM-11", n, "lane index must be an in-range u8 literal");
        None
    }

    fn packet_from_inline(
        &mut self,
        source: ValueId,
        item: TyId,
        out: Vector,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let array = self.t.mk(TyKind::Array(scalar(out.lane()), out.lanes()));
        let place = self.place_ty(array, n)?;
        let to = self.new_slot(place, n);
        let input = value_ty(&self.t, item).ok().flatten()?;
        let lane = Ty::Scalar(out.lane());
        for i in 0..out.lanes() {
            let i = self.konst(Ty::Scalar(Scalar::U64), i, n)?;
            let steps = [Step::Index(i)];
            let from = self.address(AddressBase::Value(source), &steps, PlaceTy::Value(input), n);
            let word = self.read_bits(from, input, n);
            let value = self.numeric_convert(lane, ConvertMode::IntToFloat, word, n)?;
            let at = self.address(AddressBase::Address(to), &steps, PlaceTy::Value(lane), n);
            self.inst(Inst::Store { address: at, value }, n);
        }
        let ptr = self.pointer(to, n);
        let ty = self.vector_type(out);
        self.emit_simd(SimdOp::From, ty, Some(ptr), None, n)
    }

    fn packet_to_int(
        &mut self,
        operand: ValueId,
        shape: Vector,
        item: TyId,
        ty: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let integer = value_ty(&self.t, item).ok().flatten()?;
        let place = self.place_ty(ty, n)?;
        let to = self.new_slot(place, n);
        let status = Ty::Scalar(Scalar::U8);
        let no = self.new_block(&[status]);
        let join = self.new_block(&[]);
        let zero = self.konst(status, 0, n)?;
        let mut words = Vec::new();
        for i in 0..shape.lanes() {
            let lane = self.value(Ty::Scalar(shape.lane()));
            self.inst(
                Inst::SimdExtract {
                    result: lane,
                    operand,
                    index: i as u8,
                },
                n,
            );
            let result = self.value(integer);
            let flag = self.value(status);
            self.inst(
                Inst::Convert {
                    result,
                    flag: Some(flag),
                    operand: lane,
                    mode: ConvertMode::FloatToInt,
                },
                n,
            );
            let ok = self.numeric_compare(CompareOp::Eq, flag, zero, n);
            let next = self.new_block(&[]);
            let yes = self.edge(next, &[]);
            let failed = self.edge(no, &[flag]);
            self.end(
                Terminator::Branch {
                    condition: ok,
                    yes,
                    no: failed,
                },
                Some(n),
            );
            self.start(next);
            words.push(result);
        }
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        for (i, value) in words.into_iter().enumerate() {
            let index = self.konst(Ty::Scalar(Scalar::U64), i as u64, n)?;
            let at = self.address(
                AddressBase::Address(to),
                &[Step::CaseField { case: 0, field: 0 }, Step::Index(index)],
                PlaceTy::Value(integer),
                n,
            );
            self.inst(Inst::Store { address: at, value }, n);
        }
        self.jump(join, &[], n);
        self.start(no);
        let flag = self.block_params(no)[0];
        self.float_conversion_error(to, flag, join, n)?;
        self.start(join);
        Some(self.pointer(to, n))
    }
}
