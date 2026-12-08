use super::*;

impl<T: TyRead> Shapes<'_, T> {
    pub(crate) fn indirect_signature_parts(
        &mut self,
        params: &[(Mode, TyId)],
        result: TyId,
    ) -> Option<SigId> {
        let mut ir_params = Vec::with_capacity(params.len() + 1);
        let mut abi = crate::body::scalar_abi::SignatureAbi {
            params: Vec::with_capacity(params.len() + 1),
            result: true,
            indirect: true,
        };
        let env_pt = self.intern_pointee(Pointee::Token(TokenKind::Env));
        ir_params.push(Param::Value(Ty::Ptr(env_pt)));
        abi.params.push(false);
        for &(mode, pty) in params {
            let c = self.shape_carried(pty)?;
            let p = if mode == Mode::Mut {
                let place = match c {
                    Carried::Value(t) => PlaceTy::Value(t),
                    Carried::Nothing | Carried::Address => {
                        PlaceTy::Declared(TypeId(self.shape(pty)?.0))
                    }
                };
                Param::Address {
                    place,
                    loan: Loan::Mut,
                }
            } else {
                match c {
                    Carried::Nothing => continue,
                    Carried::Value(t @ Ty::Vector(_)) => Param::Address {
                        place: PlaceTy::Value(t),
                        loan: crate::body::loan(mode),
                    },
                    Carried::Value(t) => Param::Value(t),
                    Carried::Address => Param::Address {
                        place: PlaceTy::Declared(TypeId(self.shape(pty)?.0)),
                        loan: crate::body::loan(mode),
                    },
                }
            };
            abi.params.push(
                mode != Mode::Mut
                    && matches!(
                        p,
                        Param::Address {
                            place: PlaceTy::Declared(_),
                            ..
                        }
                    ),
            );
            ir_params.push(p);
        }
        let (results, dest) = match self.shape_carried(result)? {
            Carried::Nothing => (vec![], None),
            Carried::Value(Ty::Vector(_)) => {
                abi.result = false;
                (vec![], Some(TypeId(self.shape(result)?.0)))
            }
            Carried::Value(t) => (vec![t], None),
            Carried::Address => (vec![], Some(TypeId(self.shape(result)?.0))),
        };
        let signature = Signature {
            params: ir_params,
            results,
            dest,
            anchors: vec![],
            never: result == NEVER,
        };
        Some(
            self.source_signatures
                .intern(self.signatures, signature, abi),
        )
    }
    pub(super) fn build_pack_sig(&mut self, mut arg: TyId) -> Option<SigRef> {
        while let TyKind::Anchored(x, _) = *self.types.kind(arg) {
            arg = x;
        }
        match self.types.kind(arg).clone() {
            TyKind::Fn(parameters, result, _, Callable::Plain) => {
                let mut params = Vec::new();
                for (mode, pty) in parameters {
                    let c = self.shape_carried(pty)?;
                    match (mode, c) {
                        (Mode::Mut, Carried::Address) => {
                            let row = TypeId(self.shape(pty)?.0);
                            params.push(Param::Address {
                                place: crate::body::scalar_abi::mut_place(self.shapes, row),
                                loan: Loan::Mut,
                            });
                        }
                        (Mode::Mut, Carried::Value(t)) => {
                            params.push(Param::Address {
                                place: PlaceTy::Value(t),
                                loan: Loan::Mut,
                            });
                        }
                        (Mode::Mut, Carried::Nothing) => {
                            let row = TypeId(self.shape(pty)?.0);
                            params.push(Param::Address {
                                place: PlaceTy::Declared(row),
                                loan: Loan::Mut,
                            });
                        }
                        (_, Carried::Nothing) => {}
                        (_, Carried::Value(t)) => params.push(Param::Value(t)),
                        (_, Carried::Address) => {
                            let row = TypeId(self.shape(pty)?.0);
                            match self.shapes[row.index()].carried {
                                Carried::Value(value) => params.push(Param::Value(value)),
                                Carried::Nothing => {}
                                Carried::Address => params.push(Param::Address {
                                    place: PlaceTy::Declared(row),
                                    loan: crate::body::loan(mode),
                                }),
                            }
                        }
                    }
                }
                let dest = if matches!(self.shape_carried(result)?, Carried::Nothing) {
                    None
                } else {
                    Some(TypeId(self.shape(result)?.0))
                };
                let mut adapter = Signature::new(params, vec![], dest);
                adapter.never = result == NEVER;
                let abi = crate::body::scalar_abi::SignatureAbi {
                    params: adapter
                        .params
                        .iter()
                        .map(|param| {
                            matches!(
                                param,
                                Param::Address {
                                    loan: Loan::Take | Loan::View,
                                    ..
                                }
                            )
                        })
                        .collect(),
                    result: false,
                    indirect: false,
                };
                let id = self.source_signatures.intern(self.signatures, adapter, abi);
                Some(SigRef(id.0))
            }
            TyKind::Param(_) if self.module => {
                let param_row = TypeId(self.shape(arg)?.0);
                let sig = Signature::new(vec![], vec![], Some(param_row));
                let id = self.source_signatures.intern(
                    self.signatures,
                    sig,
                    crate::body::scalar_abi::SignatureAbi::default(),
                );
                if let Some(map) = self.code_param_sigs.as_deref_mut() {
                    map.insert(id, ParamSigKind::Pack(param_row));
                }
                Some(SigRef(id.0))
            }
            _ if !self.module => {
                let id = self.source_signatures.intern(
                    self.signatures,
                    Signature::new(vec![], vec![], None),
                    crate::body::scalar_abi::SignatureAbi::default(),
                );
                Some(SigRef(id.0))
            }
            _ => None,
        }
    }
}
