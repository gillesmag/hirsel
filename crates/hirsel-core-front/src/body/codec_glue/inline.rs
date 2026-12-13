use super::*;
use hirsel_core_ir::CopyLen;

impl Derive<'_> {
    pub(super) fn inline_array(&self) -> Option<(FieldTy, u64)> {
        match &self.module.types[self.rows.tuple.index()].held {
            Some(FieldTy::Array(item, count)) => Some(((**item).clone(), *count)),
            Some(FieldTy::Vector(v)) => Some((FieldTy::Scalar(v.lane()), v.lanes())),
            _ => None,
        }
    }

    pub(super) fn encode_inline(
        &mut self,
        c: &mut Code,
        tuple: AddressId,
        out: AddressId,
        outcome: Option<(BlockId, AddressId)>,
        item: FieldTy,
        count: u64,
    ) -> Result<(), String> {
        if let Some((_, result)) = outcome {
            c.inst(Inst::SetCase {
                address: result,
                case: 0,
            });
        }
        if count == 0 {
            Self::returns(c);
            if let Some((failed, _)) = outcome {
                c.start(failed);
                Self::returns(c);
            }
            return Ok(());
        }
        if self.rows.format == Format::Value
            && item == FieldTy::Scalar(Scalar::U8)
            && let Some((_, result)) = outcome
        {
            let view = Self::slot(c, self.rows.bytes);
            let lo = c.constant(0);
            let hi = c.constant(count);
            c.inst(Inst::Carrier {
                to: view,
                kind: CarrierKind::Slice {
                    from: tuple,
                    lo,
                    hi,
                },
            });
            let mut sig = CodecOp::Encode.sealed(
                self.module,
                self.rows.bytes,
                self.rows.codec,
                self.rows.decoded,
                self.rows,
                Format::Value,
            );
            sig.params.remove(0);
            let (encode, signature) = self.sibling("encode_octets", vec![], sig);
            self.call(
                c,
                Callee::Direct(encode),
                signature,
                &[Arg::Address(result), Arg::Address(view), Arg::Address(out)],
            );
            Self::returns(c);
            if let Some((failed, _)) = outcome {
                c.start(failed);
                Self::returns(c);
            }
            return Ok(());
        }
        let _ = item;
        let count = c.constant(count);
        for_elements(c, count, |c, index| {
            let part = self.rows.parts[0].ty;
            let mut args = Vec::new();
            if let Some((_, result)) = outcome {
                args.push(Arg::Address(result));
            }
            let carried = self.module.types[part.index()].carried;
            if carried != Carried::Nothing {
                args.push(match carried {
                    Carried::Value(ty @ Ty::Vector(_)) => Arg::Address(Self::address(
                        c,
                        AddressBase::Address(tuple),
                        &[Step::Field(0), Step::Index(index)],
                        PlaceTy::Value(ty),
                    )),
                    Carried::Value(ty) => {
                        let at = Self::address(
                            c,
                            AddressBase::Address(tuple),
                            &[Step::Field(0), Step::Index(index)],
                            PlaceTy::Value(ty),
                        );
                        Arg::Value(c.read_at(at, ty))
                    }
                    _ => Arg::Address(Self::address(
                        c,
                        AddressBase::Address(tuple),
                        &[Step::Field(0), Step::Index(index)],
                        PlaceTy::Declared(part),
                    )),
                });
            }
            args.push(Arg::Address(out));
            self.call_part(c, 0, CodecOp::Encode, args)?;
            if let Some((failed, result)) = outcome {
                Self::unless_failed(c, result, failed);
            }
            Ok(())
        })?;
        Self::returns(c);
        if let Some((failed, _)) = outcome {
            c.start(failed);
            Self::returns(c);
        }
        Ok(())
    }

    pub(super) fn encode_lanes(
        &mut self,
        c: &mut Code,
        v: hirsel_core_layout::Vector,
        value: ValueId,
        result: AddressId,
        out: AddressId,
        failed: BlockId,
    ) -> Result<(), String> {
        c.inst(Inst::SetCase {
            address: result,
            case: 0,
        });
        let at = Self::address(
            c,
            AddressBase::Value(value),
            &[],
            PlaceTy::Value(Ty::Vector(v)),
        );
        for index in 0..v.lanes() {
            let offset = c.constant(index * v.lane().size());
            let place = Self::address(
                c,
                AddressBase::Address(at),
                &[Step::Byte(offset)],
                PlaceTy::Value(Ty::Scalar(v.lane())),
            );
            let lane = c.read_at(place, Ty::Scalar(v.lane()));
            let args = vec![Arg::Address(result), Arg::Value(lane), Arg::Address(out)];
            self.call_part(c, 0, CodecOp::Encode, args)?;
            Self::unless_failed(c, result, failed);
        }
        Self::returns(c);
        c.start(failed);
        Self::returns(c);
        Ok(())
    }

    pub(super) fn decode_lanes(
        &mut self,
        c: &mut Code,
        v: hirsel_core_layout::Vector,
        result: AddressId,
        input: AddressId,
        position: AddressId,
        error: TypeId,
    ) -> Result<(), String> {
        c.inst(Inst::SetCase {
            address: result,
            case: 0,
        });
        let part = self.rows.parts[0];
        let slot = Self::slot(c, part.decoded);
        let lane_ty = Ty::Scalar(v.lane());
        let lane_place = PlaceTy::Value(lane_ty);
        for index in 0..v.lanes() {
            self.call_part(
                c,
                0,
                CodecOp::Decode,
                vec![
                    Arg::Address(slot),
                    Arg::Address(input),
                    Arg::Address(position),
                ],
            )?;
            let failed = c.block(&[]);
            Self::unless_failed(c, slot, failed);
            let next = c.current();
            c.start(failed);
            Self::decode_error(c, slot, result, error);
            Self::returns(c);
            c.start(next);
            let from = Self::address(
                c,
                AddressBase::Address(slot),
                &[Step::CaseField { case: 0, field: 0 }],
                lane_place,
            );
            c.inst(Inst::SetCase {
                address: result,
                case: 0,
            });
            let offset = c.constant(index * v.lane().size());
            let to = Self::address(
                c,
                AddressBase::Address(result),
                &[Step::CaseField { case: 0, field: 0 }, Step::Byte(offset)],
                lane_place,
            );
            let lane = c.read_at(from, lane_ty);
            c.inst(Inst::Store {
                address: to,
                value: lane,
            });
        }
        Self::returns(c);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn decode_inline(
        &mut self,
        c: &mut Code,
        result: AddressId,
        input: AddressId,
        position: AddressId,
        error: TypeId,
        item: &FieldTy,
        count: u64,
    ) -> Result<(), String> {
        c.inst(Inst::SetCase {
            address: result,
            case: 0,
        });
        if count == 0 {
            Self::returns(c);
            return Ok(());
        }
        let wrapped = matches!(
            &self.module.types[self.rows.decoded.index()].body,
            ShapeBody::Variant(cs)
                if matches!(cs.first().and_then(|c| c.fields.first()).map(|f| &f.ty), Some(FieldTy::Inline(_)))
        );
        if self.rows.format == Format::Value && *item == FieldTy::Scalar(Scalar::U8) {
            let u64t = Ty::Scalar(Scalar::U64);
            let len_addr = Self::address(
                c,
                AddressBase::Address(input),
                &[Step::Field(0), Step::Seq(SeqWord::Len)],
                PlaceTy::Value(u64t),
            );
            let len = c.read_at(len_addr, u64t);
            let pos = c.read_at(position, u64t);
            let count_val = c.constant(count);
            let end = c.value(u64t);
            let over = c.value(Ty::Scalar(Scalar::Bool));
            c.inst(Inst::IntArith {
                result: end,
                flag: Some(over),
                op: ArithOp::Add,
                mode: ArithMode::Checked,
                left: pos,
                right: count_val,
            });
            let no_over = c.value(Ty::Scalar(Scalar::Bool));
            c.inst(Inst::Unary {
                result: no_over,
                op: UnaryOp::Not,
                operand: over,
                fail: None,
            });
            let fits = c.compare(CompareOp::Le, end, len);
            let ok = c.value(Ty::Scalar(Scalar::Bool));
            c.inst(Inst::Binary {
                result: ok,
                op: BinaryOp::BitAnd,
                left: no_over,
                right: fits,
                fail: None,
            });
            let fast = c.block(&[]);
            let slow = c.block(&[]);
            c.branch(ok, fast, slow);
            c.start(fast);
            let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
            let zero = c.constant(0);
            let from = Self::address(
                c,
                AddressBase::Address(input),
                &[Step::Deref, Step::Index(pos)],
                byte,
            );
            let to_steps: &[Step] = if wrapped {
                &[
                    Step::CaseField { case: 0, field: 0 },
                    Step::Field(0),
                    Step::Index(zero),
                ]
            } else {
                &[Step::CaseField { case: 0, field: 0 }, Step::Index(zero)]
            };
            let to = Self::address(c, AddressBase::Address(result), to_steps, byte);
            c.inst(Inst::Copy {
                to,
                from,
                len: CopyLen::Elements(count_val),
                transfer: Transfer::Plain,
            });
            c.inst(Inst::Store {
                address: position,
                value: end,
            });
            Self::returns(c);
            c.start(slow);
        }
        let part = self.rows.parts[0];
        let slot = Self::slot(c, part.decoded);
        let count = c.constant(count);
        let stride = c.field_size(item);
        let has_value =
            hirsel_core_layout::field_size(&self.module.types, &self.recipes, item).0 != 0;
        let drop = self.recipes[part.ty.index()].drop.is_some();
        for_elements(c, count, |c, index| {
            self.call_part(
                c,
                0,
                CodecOp::Decode,
                vec![
                    Arg::Address(slot),
                    Arg::Address(input),
                    Arg::Address(position),
                ],
            )?;
            let failed = c.block(&[]);
            Self::unless_failed(c, slot, failed);
            let next = c.current();
            c.start(failed);
            c.inst(Inst::SetCase {
                address: result,
                case: 0,
            });
            if drop {
                let arr_steps: &[Step] = if wrapped {
                    &[Step::CaseField { case: 0, field: 0 }, Step::Field(0)]
                } else {
                    &[Step::CaseField { case: 0, field: 0 }]
                };
                let arr = Self::address(
                    c,
                    AddressBase::Address(result),
                    arr_steps,
                    PlaceTy::Value(Ty::Scalar(Scalar::U8)),
                );
                let head = c.block(&[Ty::Scalar(Scalar::U64)]);
                let body = c.block(&[]);
                let done = c.block(&[]);
                c.jump(head, &[index]);
                c.start(head);
                let j = c.params(head)[0];
                let zero = c.constant(0);
                let more = c.compare(CompareOp::Gt, j, zero);
                c.branch(more, body, done);
                c.start(body);
                let one = c.constant(1);
                let earlier = c.binary(BinaryOp::Sub, j, one);
                let address = Self::address(
                    c,
                    AddressBase::Address(arr),
                    &[Step::Index(earlier)],
                    PlaceTy::Declared(part.ty),
                );
                c.inst(Inst::Drop {
                    address,
                    ty: part.ty,
                    fail: None,
                });
                c.jump(head, &[earlier]);
                c.start(done);
            }
            Self::decode_error(c, slot, result, error);
            Self::returns(c);
            c.start(next);
            if has_value {
                let place = self.part_place(part.ty);
                let from = Self::address(
                    c,
                    AddressBase::Address(slot),
                    &[Step::CaseField { case: 0, field: 0 }],
                    place,
                );
                c.inst(Inst::SetCase {
                    address: result,
                    case: 0,
                });
                let steps: &[Step] = if wrapped {
                    &[
                        Step::CaseField { case: 0, field: 0 },
                        Step::Field(0),
                        Step::Index(index),
                    ]
                } else {
                    &[Step::CaseField { case: 0, field: 0 }, Step::Index(index)]
                };
                let to = Self::address(c, AddressBase::Address(result), steps, place);
                c.inst(Inst::Copy {
                    to,
                    from,
                    len: CopyLen::Whole,
                    transfer: Transfer::Move,
                });
            }
            Ok(())
        })?;
        Self::returns(c);
        Ok(())
    }

    pub(super) fn decode_error(c: &mut Code, slot: AddressId, result: AddressId, error: TypeId) {
        let field = [Step::CaseField { case: 1, field: 0 }];
        let place = PlaceTy::Declared(error);
        let from = Self::address(c, AddressBase::Address(slot), &field, place);
        c.inst(Inst::SetCase {
            address: result,
            case: 1,
        });
        let to = Self::address(c, AddressBase::Address(result), &field, place);
        c.inst(Inst::Copy {
            to,
            from,
            len: CopyLen::Whole,
            transfer: Transfer::Move,
        });
    }
}

pub(super) fn for_elements(
    c: &mut Code,
    count: ValueId,
    body: impl FnOnce(&mut Code, ValueId) -> Result<(), String>,
) -> Result<(), String> {
    let zero = c.constant(0);
    let one = c.constant(1);
    let head = c.block(&[Ty::Scalar(Scalar::U64)]);
    let step = c.block(&[]);
    let done = c.block(&[]);
    c.jump(head, &[zero]);
    c.start(head);
    let index = c.params(head)[0];
    let more = c.compare(CompareOp::Lt, index, count);
    c.branch(more, step, done);
    c.start(step);
    body(c, index)?;
    let next = c.binary(BinaryOp::Add, index, one);
    c.jump(head, &[next]);
    c.start(done);
    Ok(())
}

impl Emitter {
    pub(in crate::body) fn ensure_codec(&mut self, p: &Program, t: &mut impl TyRead, mut ty: TyId) {
        while let TyKind::Anchored(x, _) = *t.kind(ty) {
            ty = x;
        }
        let Some(row) = self.type_row(p, t, ty) else {
            return;
        };
        if self.module.types[row.index()].codec.is_some() {
            return;
        }
        let parameterized = has_param(t, ty);
        if !parameterized
            && crate::decls::has_bounds(&p.decls, t, ty, &[]) & crate::decls::CODEC == 0
        {
            return;
        }
        match t.kind(ty).clone() {
            TyKind::Tuple(xs) => {
                if p.structural_codecs().rows_empty() {
                    return;
                }
                for x in xs {
                    self.ensure_codec(p, t, x);
                }
                self.product_codec(p, t, ty, row);
            }
            TyKind::Array(x, _) => {
                if p.structural_codecs().rows_empty() {
                    return;
                }
                self.ensure_codec(p, t, x);
                self.product_codec(p, t, ty, row);
            }
            TyKind::Vector(_) => {
                if p.structural_codecs().rows_empty() {
                    return;
                }
                self.product_codec(p, t, ty, row);
            }
            TyKind::Adt(d, args) => {
                if let Some(maker) = p.decls[d.index()].codec().and_then(|c| c.maker) {
                    let result = if args.is_empty() {
                        self.row(p, t, maker as usize)
                    } else {
                        self.instance(p, t, maker as usize, &args)
                    };
                    if let Ok((func, _)) = result {
                        std::sync::Arc::make_mut(&mut self.module.types[row.index()]).codec =
                            Some(hirsel_core_layout::FuncRef(func.0));
                    }
                    return;
                }
                if let Some((maker, maker_args)) = p.structural_codecs().maker(&*t, d, &args) {
                    let result = if maker_args.is_empty() {
                        self.row(p, t, maker as usize)
                    } else {
                        self.instance(p, t, maker as usize, &maker_args)
                    };
                    if let Ok((func, _)) = result {
                        std::sync::Arc::make_mut(&mut self.module.types[row.index()]).codec =
                            Some(hirsel_core_layout::FuncRef(func.0));
                    }
                }
            }
            _ => {}
        }
    }
}
