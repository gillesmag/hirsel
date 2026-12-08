use super::*;

impl Cx<'_, '_, '_> {
    /// Secret key operations: the runtime's error tag is the
    /// `KeyError` case plus one; `Capacity` carries requested and available.
    /// `secret.Nonce` as the AEAD sink's four operands: the case, the `Public` carrier,
    /// and the `Sealed` secret's designation and `seq` (TLS-5, sealed nonces). The
    /// adapter reads only the operands of the case it is given.
    fn aead_nonce(&mut self, ty: TyId, at: AddressId, n: NodeId) -> Option<[ValueId; 4]> {
        let (k, u) = (Ty::Scalar(Scalar::U8), Ty::Scalar(Scalar::U64));
        let carrier_ty = {
            let TyKind::Adt(d, _) = self.t.kind(ty) else {
                return None;
            };
            let DeclBody::Variant(cases) = &self.p.decls[d.index()].body else {
                return None;
            };
            let child = cases[0].fields[0].ty;
            let row = self.runtime_type(child, n)?;
            self.e.decl_ptr(row)
        };
        let tag = self.net_case(at, n);
        let public = self.runtime_compare(Ty::Scalar(Scalar::U32), tag, 0, n)?;
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[k, carrier_ty, u, u]);
        self.runtime_branch(public, yes, no, n);
        self.start(yes);
        let zero = self.konst(k, 0, n)?;
        let carrier = self.net_read_case(ty, at, 0, 0, n)?;
        let none = self.konst(u, 0, n)?;
        self.jump(join, &[zero, carrier, none, none], n);
        self.start(no);
        let one = self.konst(k, 1, n)?;
        let unused = self.konst(carrier_ty, 0, n)?;
        let secret = self.net_read_case(ty, at, 1, 0, n)?;
        let secret = self.runtime_key(secret, n);
        let seq = self.net_read_case(ty, at, 1, 1, n)?;
        self.jump(join, &[one, unused, secret, seq], n);
        self.start(join);
        let values = self.block_params(join);
        Some([values[0], values[1], values[2], values[3]])
    }

    pub(super) fn runtime_secret_key(
        &mut self,
        op: HostOp,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u = Ty::Scalar(Scalar::U64);
        let first = vals[0]?;
        let mut operands = match op {
            HostOp::SecretOfferClient
            | HostOp::SecretAnswerServer
            | HostOp::SecretSignKey
            | HostOp::SecretSignKeyFromSeed => {
                vec![self.runtime_alg(f, 0, vals[0], n)?]
            }
            HostOp::MlKemDraw
            | HostOp::MlKemShared
            | HostOp::SecretKeyShare
            | HostOp::SecretTicketKey
            | HostOp::Hse1Seal => vec![first],
            // The share is consumed whatever the result (TLS-8).
            HostOp::SecretFinishClient | HostOp::SecretAgree => {
                let share = self.runtime_key(first, n);
                self.consume(vals[0], n);
                vec![share]
            }
            _ => vec![self.runtime_key(first, n)],
        };
        match op {
            HostOp::MlKemShared | HostOp::SecretTicketKey => {}
            HostOp::SecretOfferClient => operands.extend([vals[1]?, vals[2]?]),
            HostOp::SecretAnswerServer => operands.extend([vals[1]?, vals[2]?, vals[3]?]),
            HostOp::SecretFinishClient => operands.push(vals[1]?),
            HostOp::MlKemDraw => operands.push(vals[1]?),
            HostOp::SecretTicketSeal => {
                operands.extend([self.runtime_key(vals[1]?, n), vals[2]?, vals[3]?, vals[4]?])
            }
            HostOp::SecretTicketOpen | HostOp::Hse1OpenChunk => {
                operands.extend([vals[1]?, vals[2]?, vals[3]?])
            }
            HostOp::Hse1Recipient => operands.push(vals[1]?),
            HostOp::Hse1Open => operands.extend([vals[1]?, vals[2]?]),
            HostOp::Hse1Seal => operands.extend([vals[1]?, vals[2]?, vals[3]?, vals[4]?]),
            HostOp::Hse1SealChunk => operands.push(vals[1]?),
            HostOp::SecretWrap => operands.extend([self.runtime_key(vals[1]?, n), vals[2]?]),
            HostOp::SecretUnwrap | HostOp::SecretRedact => operands.extend([vals[1]?, vals[2]?]),
            HostOp::SecretRedactor => {}
            HostOp::SecretRedactorAdd => operands.push(self.runtime_key(vals[1]?, n)),
            HostOp::SecretRedactFinish => operands.push(vals[1]?),
            HostOp::SecretSignKey => operands.extend([vals[1]?, vals[2]?, vals[3]?]),
            HostOp::SecretAgree => operands.extend([vals[1]?, vals[2]?]),
            HostOp::SecretSignKeyFromSeed => {
                operands.extend([self.runtime_key(vals[1]?, n), vals[2]?, vals[3]?])
            }
            HostOp::SecretAeadSeal | HostOp::SecretAeadOpen => {
                operands.push(self.runtime_alg(f, 1, vals[1], n)?);
                let ty = self.p.fns[f].params[2].ty;
                let (_, at) = self.runtime_place(ty, vals[2], n)?;
                operands.extend(self.aead_nonce(ty, at, n)?);
                operands.extend([vals[3]?, vals[4]?, vals[5]?]);
            }
            HostOp::SecretSign
            | HostOp::SecretSignTlsServerVerify
            | HostOp::SecretPublicKey
            | HostOp::SecretKeyShare => {
                let alg = self.runtime_alg(f, 1, vals[1], n)?;
                if matches!(op, HostOp::SecretKeyShare | HostOp::SecretPublicKey) {
                    operands.extend([alg, vals[2]?]);
                } else {
                    operands.extend([alg, vals[2]?, vals[3]?, vals[4]?]);
                }
            }
            _ => unreachable!("runtime_net routes only secret key, AEAD, and HSE1 operations here"),
        }
        let args: Vec<_> = operands.into_iter().map(Arg::Value).collect();
        let [value, error, _, written] = self.runtime_row(RtOp::Host(op), &args, n)?;
        let byte = Ty::Scalar(Scalar::U8);
        let ok = self.runtime_compare(byte, error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                {
                    cx.runtime_store(at, &[], u, value, n);
                }
            },
            |cx, to, ty| {
                let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                else {
                    return;
                };
                let join = cx.new_block(&[]);
                for case in 0..3 {
                    let Some(this) = cx.runtime_compare(byte, error, case as u64 + 1, n) else {
                        return;
                    };
                    let yes = cx.new_block(&[]);
                    let no = cx.new_block(&[]);
                    cx.runtime_branch(this, yes, no, n);
                    cx.start(yes);
                    cx.inst(Inst::SetCase { address: at, case }, n);
                    cx.jump(join, &[], n);
                    cx.start(no);
                }
                cx.inst(
                    Inst::SetCase {
                        address: at,
                        case: 3,
                    },
                    n,
                );
                let capacity = cx.capacity_ty(n);
                if let Some(field) =
                    cx.runtime_field(at, &[Step::CaseField { case: 3, field: 0 }], capacity, n)
                {
                    cx.runtime_capacity(field, value, written, n);
                }
                cx.jump(join, &[], n);
                cx.start(join);
            },
        )
    }

    /// The `u64` case of the algorithm enum passed as parameter `param` of `f`.
    fn runtime_alg(
        &mut self,
        f: usize,
        param: usize,
        val: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let (_, at) = self.runtime_place(self.p.fns[f].params[param].ty, val, n)?;
        let tag = self.net_case(at, n);
        let alg = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Convert {
                result: alg,
                flag: None,
                operand: tag,
                mode: ConvertMode::Widen,
            },
            n,
        );
        Some(alg)
    }

    pub(super) fn runtime_secret_mac(
        &mut self,
        op: HostOp,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u = Ty::Scalar(Scalar::U64);
        let signing = op.secret_mac_signs();
        let jws = matches!(op, HostOp::SecretJwsHmacSign | HostOp::SecretJwsHmacVerify);
        let data = if jws { 2 } else { 1 };
        let third = if signing {
            let TyKind::Adt(_, arguments) = self.t.kind(result).clone() else {
                unreachable!("the MAC builtin returns a Result")
            };
            let id = self.runtime_type(arguments[0], n)?;
            let output = self.new_slot(PlaceTy::Declared(id), n);
            self.pointer(output, n)
        } else {
            vals[data + 1]?
        };
        let secret = self.runtime_key(vals[0]?, n);
        let mut args = vec![
            Arg::Value(secret),
            Arg::Value(vals[data]?),
            Arg::Value(third),
        ];
        if jws {
            args.push(Arg::Value(self.runtime_alg(f, 1, vals[1], n)?));
        }
        let [value, error, ..] = self.runtime_row(RtOp::Host(op), &args, n)?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                let value = if signing {
                    Some(third)
                } else {
                    cx.runtime_nonzero(u, value, n)
                };
                cx.runtime_case_payload(to, 0, ty, value, n);
            },
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    if jws {
                        let short = cx
                            .runtime_compare(Ty::Scalar(Scalar::U8), error, 2, n)
                            .unwrap();
                        let too_short = cx.new_block(&[]);
                        let denied = cx.new_block(&[]);
                        let join = cx.new_block(&[]);
                        cx.runtime_branch(short, too_short, denied, n);
                        cx.start(too_short);
                        cx.inst(
                            Inst::SetCase {
                                address: at,
                                case: 1,
                            },
                            n,
                        );
                        cx.jump(join, &[], n);
                        cx.start(denied);
                        cx.inst(
                            Inst::SetCase {
                                address: at,
                                case: 0,
                            },
                            n,
                        );
                        cx.jump(join, &[], n);
                        cx.start(join);
                        return;
                    }
                    cx.inst(
                        Inst::SetCase {
                            address: at,
                            case: 0,
                        },
                        n,
                    );
                }
            },
        )
    }

    pub(super) fn runtime_secret_seal(
        &mut self,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let bytes = self.p.fns[f].params[0].ty;
        let rep = self.rep_at(bytes, n)?;
        let source = vals[0]?;
        let [value, tag, _, available] = self.runtime_row(
            RtOp::Host(HostOp::SecretSeal),
            &[Arg::Value(source), Arg::Value(vals[1]?)],
            n,
        )?;
        let byte = Ty::Scalar(Scalar::U8);
        let ok = self.runtime_compare(byte, tag, 0, n)?;
        // Success drops the wiped source. The error arm moves its carrier.
        self.consume(Some(source), n);
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                cx.drop_field(Some(source), bytes, n);
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                {
                    cx.runtime_store(at, &[], Ty::Scalar(Scalar::U64), value, n);
                }
            },
            |cx, to, pair| {
                let TyKind::Tuple(fields) = cx.t.kind(pair) else {
                    unreachable!("secret.seal returns its error and source as a tuple");
                };
                let error_ty = fields[0];
                let Some(to) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], pair, n)
                else {
                    return;
                };
                let Some(returned) = cx.runtime_field(to, &[Step::Field(1)], bytes, n) else {
                    return;
                };
                cx.install(returned, rep, Some(source), n);
                let Some(error) = cx.runtime_field(to, &[Step::Field(0)], error_ty, n) else {
                    return;
                };
                cx.runtime_secret_error(error, tag, value, available, n);
            },
        )
    }

    pub(super) fn runtime_secret_error(
        &mut self,
        error: AddressId,
        tag: ValueId,
        value: ValueId,
        available: ValueId,
        n: NodeId,
    ) {
        // Seal and derive use the u8 outcome tag. Stdin policy errors use the u32 code.
        let tag_ty = self.b.values[tag.index()];
        let Some(invalid) = self.runtime_compare(tag_ty, tag, 1, n) else {
            return;
        };
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.runtime_branch(invalid, yes, no, n);
        self.start(yes);
        self.runtime_case_payload(error, 0, UNIT, None, n);
        self.jump(join, &[], n);
        self.start(no);
        self.inst(
            Inst::SetCase {
                address: error,
                case: 1,
            },
            n,
        );
        let capacity = self.capacity_ty(n);
        if let Some(at) =
            self.runtime_field(error, &[Step::CaseField { case: 1, field: 0 }], capacity, n)
        {
            self.runtime_capacity(at, value, available, n);
        }
        self.jump(join, &[], n);
        self.start(join);
    }
}
