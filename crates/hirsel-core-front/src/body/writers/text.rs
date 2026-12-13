use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn append_text(
        &mut self,
        frame: ValueId,
        region: ValueId,
        source: ValueId,
        scalar: bool,
        n: NodeId,
    ) -> Option<AddressId> {
        use hirsel_core_ir::RtOp;
        let (op, param, arg) = if scalar {
            (
                RtOp::WriterScalar,
                Param::Value(Ty::Scalar(Scalar::Char)),
                Arg::Value(source),
            )
        } else {
            let Some(Pointee::Place(place @ PlaceTy::Declared(input))) =
                self.e.pointee_of(self.b.values[source.index()]).cloned()
            else {
                return None;
            };
            let address = self.address(AddressBase::Value(source), &[], place, n);
            (
                RtOp::WriterPush { input },
                Param::Address {
                    place,
                    loan: Loan::View,
                },
                Arg::Address(address),
            )
        };
        let fit = self.writer_output(Scalar::Bool, n)?;
        self.call_writer_operation(
            frame,
            region,
            false,
            op,
            [
                (param, arg),
                (Self::output_param(Scalar::Bool), Arg::Address(fit)),
            ],
            n,
        )?;
        Some(fit)
    }

    pub(super) fn append(
        &mut self,
        frame: ValueId,
        region: ValueId,
        fty: TyId,
        f: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let callback = self.place_row(fty, "a scoped writer callback needs a closure place", n)?;
        let place = PlaceTy::Declared(callback);
        let closure = self.address(AddressBase::Value(f), &[], place, n);
        let fit = self.writer_output(Scalar::Bool, n)?;
        self.call_writer_operation(
            frame,
            region,
            false,
            RtOp::WriterAppend { callback },
            [
                (
                    Param::Address {
                        place,
                        loan: Loan::View,
                    },
                    Arg::Address(closure),
                ),
                (Self::output_param(Scalar::Bool), Arg::Address(fit)),
            ],
            n,
        )?;
        self.writer_result(result, fit, None, n)
    }

    fn output_param(s: Scalar) -> Param {
        Param::Address {
            place: PlaceTy::Value(Ty::Scalar(s)),
            loan: Loan::Mut,
        }
    }

    fn writer_output(&mut self, scalar: Scalar, n: NodeId) -> Option<AddressId> {
        let ty = Ty::Scalar(scalar);
        let output = self.new_slot(PlaceTy::Value(ty), n);
        let zero = self.konst(ty, 0, n)?;
        self.inst(
            Inst::Store {
                address: output,
                value: zero,
            },
            n,
        );
        Some(output)
    }

    pub(super) fn emit_leaf(
        &mut self,
        frame: ValueId,
        region: ValueId,
        scalar: Scalar,
        input: AddressId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let fit = self.writer_output(Scalar::Bool, n)?;
        let id = self.writer_output(Scalar::U64, n)?;
        let start = self.writer_output(Scalar::U64, n)?;
        self.call_writer_operation(
            frame,
            region,
            true,
            hirsel_core_ir::RtOp::WriterEmitLeaf(scalar),
            [
                (
                    Param::Address {
                        place: PlaceTy::Value(Ty::Scalar(scalar)),
                        loan: Loan::View,
                    },
                    Arg::Address(input),
                ),
                (Self::output_param(Scalar::Bool), Arg::Address(fit)),
                (Self::output_param(Scalar::U64), Arg::Address(id)),
                (Self::output_param(Scalar::U64), Arg::Address(start)),
            ],
            n,
        )?;
        self.writer_result(result, fit, Some((id, start)), n)
    }

    pub(super) fn emit_plain_writer(
        &mut self,
        frame: ValueId,
        region: ValueId,
        input: TypeId,
        src: AddressId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let fit = self.writer_output(Scalar::Bool, n)?;
        let id = self.writer_output(Scalar::U64, n)?;
        let start = self.writer_output(Scalar::U64, n)?;
        self.call_writer_operation(
            frame,
            region,
            true,
            hirsel_core_ir::RtOp::WriterEmitPlain { input },
            [
                (
                    Param::Address {
                        place: PlaceTy::Declared(input),
                        loan: Loan::View,
                    },
                    Arg::Address(src),
                ),
                (Self::output_param(Scalar::Bool), Arg::Address(fit)),
                (Self::output_param(Scalar::U64), Arg::Address(id)),
                (Self::output_param(Scalar::U64), Arg::Address(start)),
            ],
            n,
        )?;
        self.writer_result(result, fit, Some((id, start)), n)
    }

    pub(super) fn writer_case(
        &mut self,
        frame: ValueId,
        region: ValueId,
        row: TypeId,
        case: u32,
        n: NodeId,
    ) -> Option<AddressId> {
        let fit = self.writer_output(Scalar::Bool, n)?;
        self.call_writer_operation(
            frame,
            region,
            false,
            hirsel_core_ir::RtOp::WriterCase { row, case },
            [(Self::output_param(Scalar::Bool), Arg::Address(fit))],
            n,
        )?;
        Some(fit)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn writer_field_callback(
        &mut self,
        frame: ValueId,
        region: ValueId,
        row: TypeId,
        case: u32,
        field: u32,
        callback: TypeId,
        closure: AddressId,
        n: NodeId,
    ) -> Option<AddressId> {
        let fit = self.writer_output(Scalar::Bool, n)?;
        self.call_writer_operation(
            frame,
            region,
            false,
            hirsel_core_ir::RtOp::WriterField {
                row,
                case,
                field,
                callback,
            },
            [
                (
                    Param::Address {
                        place: PlaceTy::Declared(callback),
                        loan: Loan::View,
                    },
                    Arg::Address(closure),
                ),
                (Self::output_param(Scalar::Bool), Arg::Address(fit)),
            ],
            n,
        )?;
        Some(fit)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn writer_field_scalar(
        &mut self,
        frame: ValueId,
        region: ValueId,
        row: TypeId,
        case: u32,
        field: u32,
        scalar: Scalar,
        input: AddressId,
        n: NodeId,
    ) -> Option<AddressId> {
        let fit = self.writer_output(Scalar::Bool, n)?;
        self.call_writer_operation(
            frame,
            region,
            false,
            hirsel_core_ir::RtOp::WriterFieldScalar {
                row,
                case,
                field,
                scalar,
            },
            [
                (
                    Param::Address {
                        place: PlaceTy::Value(Ty::Scalar(scalar)),
                        loan: Loan::View,
                    },
                    Arg::Address(input),
                ),
                (Self::output_param(Scalar::Bool), Arg::Address(fit)),
            ],
            n,
        )?;
        Some(fit)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn writer_field_value(
        &mut self,
        frame: ValueId,
        region: ValueId,
        row: TypeId,
        case: u32,
        field: u32,
        input: TypeId,
        src: AddressId,
        n: NodeId,
    ) -> Option<AddressId> {
        let fit = self.writer_output(Scalar::Bool, n)?;
        self.call_writer_operation(
            frame,
            region,
            false,
            hirsel_core_ir::RtOp::WriterFieldValue {
                row,
                case,
                field,
                input,
            },
            [
                (
                    Param::Address {
                        place: PlaceTy::Declared(input),
                        loan: Loan::View,
                    },
                    Arg::Address(src),
                ),
                (Self::output_param(Scalar::Bool), Arg::Address(fit)),
            ],
            n,
        )?;
        Some(fit)
    }

    pub(super) fn finish_writer(
        &mut self,
        frame: ValueId,
        region: ValueId,
        op: hirsel_core_ir::RtOp,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let fit = self.writer_output(Scalar::Bool, n)?;
        let id = self.writer_output(Scalar::U64, n)?;
        let start = self.writer_output(Scalar::U64, n)?;
        self.call_writer_operation(
            frame,
            region,
            true,
            op,
            [
                (Self::output_param(Scalar::Bool), Arg::Address(fit)),
                (Self::output_param(Scalar::U64), Arg::Address(id)),
                (Self::output_param(Scalar::U64), Arg::Address(start)),
            ],
            n,
        )?;
        self.writer_result(result, fit, Some((id, start)), n)
    }

    fn call_writer_operation<const N: usize>(
        &mut self,
        frame: ValueId,
        region: ValueId,
        take: bool,
        op: hirsel_core_ir::RtOp,
        operands: [(Param, Arg); N],
        n: NodeId,
    ) -> Option<()> {
        let Ty::Ptr(writer) = self.b.values[frame.index()] else {
            return None;
        };
        let Ty::Ptr(witness) = self.b.values[region.index()] else {
            return None;
        };
        let mut params = vec![
            if take {
                Param::Own(writer)
            } else {
                Param::Borrow {
                    pt: writer,
                    loan: Loan::Mut,
                }
            },
            Param::Borrow {
                pt: witness,
                loan: Loan::View,
            },
        ];
        params.extend(operands.iter().map(|(p, _)| *p));
        let signature = self.e.sig(Signature {
            params,
            dest: None,
            results: vec![],
            anchors: vec![hirsel_core_ir::writer_input_anchor()],
            never: false,
        });
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [Arg::Value(frame), Arg::Value(region)]
                .into_iter()
                .chain(operands.into_iter().map(|(_, a)| a)),
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let fail = self.fail_to(n);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(op),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        Some(())
    }

    pub(super) fn writer_result(
        &mut self,
        result: TyId,
        fit: AddressId,
        child: Option<(AddressId, AddressId)>,
        n: NodeId,
    ) -> Option<ValueId> {
        let (to, error) = self.build_result(result, n)?;
        let ok = self.read_bits(fit, Ty::Scalar(Scalar::Bool), n);
        let good = self.new_block(&[]);
        let overflow = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.branch(ok, good, overflow, n);
        self.start(good);
        if let Some((id, start)) = child {
            let id = self.read_bits(id, Ty::Scalar(Scalar::U64), n);
            let start = self.read_bits(start, Ty::Scalar(Scalar::U64), n);
            self.ok_child(to, id, start, n)?;
        } else {
            self.inst(
                Inst::SetCase {
                    address: to,
                    case: 0,
                },
                n,
            );
        }
        self.jump(join, &[], n);
        self.start(overflow);
        let e = self.error_place(to, error, n);
        self.inst(
            Inst::SetCase {
                address: e,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
        Some(self.pointer(to, n))
    }
}
