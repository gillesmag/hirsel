use super::*;

impl Derive<'_> {
    /// The element and count of an `Inline[T, n]`, or of a `Simd[T, n]`, whose codec is
    /// `Inline[T, n]`'s (SEM-11): n lanes of T in index order.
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
                // A vector part stays by address, as the codec ABI is indirect.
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

    /// Encode a vector's lanes from its place in index order, as `Inline[T, n]` writes
    /// its elements (SEM-11). `simd_extract` takes float lanes only, so each lane is
    /// read at its byte offset.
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

    /// Decode a vector's lanes into `result`'s `Ok` payload in index order (SEM-11),
    /// mirroring `encode_lanes`.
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

    /// Decode into the result in order, dropping the initialized prefix on refusal.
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
            if drop {
                let one = c.constant(1);
                for_elements(c, index, |c, i| {
                    let remaining = c.binary(BinaryOp::Sub, index, i);
                    let earlier = c.binary(BinaryOp::Sub, remaining, one);
                    let steps: &[Step] = if wrapped {
                        &[
                            Step::CaseField { case: 0, field: 0 },
                            Step::Field(0),
                            Step::Index(earlier),
                        ]
                    } else {
                        &[Step::CaseField { case: 0, field: 0 }, Step::Index(earlier)]
                    };
                    let address = Self::address(
                        c,
                        AddressBase::Address(result),
                        steps,
                        PlaceTy::Declared(part.ty),
                    );
                    c.inst(Inst::Drop {
                        address,
                        ty: part.ty,
                        fail: None,
                    });
                    Ok(())
                })?;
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
                    bytes: stride,
                });
            }
            Ok(())
        })?;
        Self::returns(c);
        Ok(())
    }

    pub(super) fn decode_error(c: &mut Code, slot: AddressId, result: AddressId, error: TypeId) {
        c.inst(Inst::SetCase {
            address: result,
            case: 1,
        });
        let field = [Step::CaseField { case: 1, field: 0 }];
        let place = PlaceTy::Declared(error);
        let to = Self::address(c, AddressBase::Address(result), &field, place);
        let from = Self::address(c, AddressBase::Address(slot), &field, place);
        let bytes = c.field_size(&FieldTy::Inline(TypeRef(error.0)));
        c.inst(Inst::Copy { to, from, bytes });
    }
}

/// Visit the fixed array's items without growing the generated code with its length.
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
    /// Ensure `ty` and the transitive arguments of its codec maker have their value
    /// codec hooks installed on demand.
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
