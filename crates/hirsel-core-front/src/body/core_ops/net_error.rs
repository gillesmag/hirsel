use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn net_case_field(
        &mut self,
        ty: TyId,
        at: AddressId,
        case: u32,
        field: u32,
        n: NodeId,
    ) -> Option<(TyId, AddressId)> {
        let TyKind::Adt(d, _) = self.t.kind(ty) else {
            return None;
        };
        let DeclBody::Variant(cases) = &self.p.decls[d.index()].body else {
            return None;
        };
        let child = cases[case as usize].fields[field as usize].ty;
        let address = self.runtime_field(at, &[Step::CaseField { case, field }], child, n)?;
        Some((child, address))
    }

    pub(super) fn runtime_case_payload(
        &mut self,
        to: AddressId,
        case: u32,
        ty: TyId,
        value: Option<ValueId>,
        n: NodeId,
    ) {
        self.inst(Inst::SetCase { address: to, case }, n);
        let rep = match self.rep(ty) {
            Ok(r) => r,
            Err(what) => {
                self.gap(n, what);
                return;
            }
        };
        if let Some(at) = self.runtime_field(to, &[Step::CaseField { case, field: 0 }], ty, n) {
            self.install(at, rep, value, n);
        }
    }

    pub(super) fn runtime_closed(
        &mut self,
        to: AddressId,
        ty: TyId,
        value: Option<ValueId>,
        n: NodeId,
    ) {
        self.runtime_case_payload(to, 0, ty, value, n);
    }

    pub(super) fn runtime_net_error(
        &mut self,
        to: AddressId,
        ty: TyId,
        error: ValueId,
        code: ValueId,
        n: NodeId,
    ) {
        let join = self.new_block(&[]);
        for case in 0..7 {
            let Some(on) =
                self.runtime_compare(Ty::Scalar(Scalar::U8), error, u64::from(case + 1), n)
            else {
                return;
            };
            let yes = self.new_block(&[]);
            let no = self.new_block(&[]);
            self.runtime_branch(on, yes, no, n);
            self.start(yes);
            self.inst(Inst::SetCase { address: to, case }, n);
            self.jump(join, &[], n);
            self.start(no);
        }
        for (tag, case) in [(12, 10), (13, 11)] {
            let on = self
                .runtime_compare(Ty::Scalar(Scalar::U8), error, tag, n)
                .unwrap();
            let yes = self.new_block(&[]);
            let no = self.new_block(&[]);
            self.runtime_branch(on, yes, no, n);
            self.start(yes);
            self.inst(Inst::SetCase { address: to, case }, n);
            if tag == 12 {
                self.runtime_store(
                    to,
                    &[Step::CaseField { case, field: 0 }],
                    Ty::Scalar(Scalar::U32),
                    code,
                    n,
                );
            }
            self.jump(join, &[], n);
            self.start(no);
        }
        let tls = self
            .runtime_compare(Ty::Scalar(Scalar::U8), error, 9, n)
            .unwrap();
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        self.runtime_branch(tls, yes, no, n);
        self.start(yes);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 8,
            },
            n,
        );
        if let Some((ty, field)) = self.net_case_field(ty, to, 8, 0, n) {
            self.runtime_tls_error(ty, field, code, n);
        }
        self.jump(join, &[], n);
        self.start(no);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 7,
            },
            n,
        );
        self.runtime_store(
            to,
            &[Step::CaseField { case: 7, field: 0 }],
            Ty::Scalar(Scalar::U32),
            code,
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
    }
    fn runtime_tls_error(&mut self, ty: TyId, to: AddressId, code: ValueId, n: NodeId) {
        let k = Ty::Scalar(Scalar::U8);
        let word = Ty::Scalar(Scalar::U32);
        let case = self.value(k);
        self.inst(
            Inst::Convert {
                result: case,
                flag: None,
                operand: code,
                mode: ConvertMode::Truncate,
            },
            n,
        );
        let divisor = self.konst(word, 256, n).unwrap();
        let shifted = self.value(word);
        let flag = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::IntArith {
                result: shifted,
                flag: Some(flag),
                op: ArithOp::Div,
                mode: ArithMode::Checked,
                left: code,
                right: divisor,
            },
            n,
        );
        let detail = self.value(k);
        self.inst(
            Inst::Convert {
                result: detail,
                flag: None,
                operand: shifted,
                mode: ConvertMode::Truncate,
            },
            n,
        );
        let join = self.new_block(&[]);
        // TlsFailure's cases in declaration order; the runtime sends no other.
        for i in 0..12 {
            let on = self.runtime_compare(k, case, u64::from(i), n).unwrap();
            let yes = self.new_block(&[]);
            let no = self.new_block(&[]);
            self.runtime_branch(on, yes, no, n);
            self.start(yes);
            self.inst(
                Inst::SetCase {
                    address: to,
                    case: i,
                },
                n,
            );
            if i == 0 {
                let (_, certificate) = self.net_case_field(ty, to, 0, 0, n).unwrap();
                // Every CertFailure but Invalid, which is also the default.
                for case in [0, 1, 2, 3, 5] {
                    let on = self.runtime_compare(k, detail, u64::from(case), n).unwrap();
                    let yes = self.new_block(&[]);
                    let no = self.new_block(&[]);
                    self.runtime_branch(on, yes, no, n);
                    self.start(yes);
                    self.inst(
                        Inst::SetCase {
                            address: certificate,
                            case,
                        },
                        n,
                    );
                    self.jump(join, &[], n);
                    self.start(no);
                }
                self.inst(
                    Inst::SetCase {
                        address: certificate,
                        case: 4,
                    },
                    n,
                );
            } else if i == 4 {
                self.runtime_store(to, &[Step::CaseField { case: 4, field: 0 }], k, detail, n);
            } else if i == 9 {
                let (_, setting) = self.net_case_field(ty, to, 9, 0, n).unwrap();
                for case in 0..3 {
                    let on = self.runtime_compare(k, detail, u64::from(case), n).unwrap();
                    let yes = self.new_block(&[]);
                    let no = self.new_block(&[]);
                    self.runtime_branch(on, yes, no, n);
                    self.start(yes);
                    self.inst(
                        Inst::SetCase {
                            address: setting,
                            case,
                        },
                        n,
                    );
                    self.jump(join, &[], n);
                    self.start(no);
                }
                self.inst(
                    Inst::SetCase {
                        address: setting,
                        case: 3,
                    },
                    n,
                );
            }
            self.jump(join, &[], n);
            self.start(no);
        }
        self.inst(
            Inst::SetCase {
                address: to,
                case: 8,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
    }
    pub(super) fn runtime_stdin_error(
        &mut self,
        to: AddressId,
        error: ValueId,
        code: ValueId,
        n: NodeId,
    ) {
        let join = self.new_block(&[]);
        for (tag, case) in [(7, 0), (6, 1)] {
            let on = self
                .runtime_compare(Ty::Scalar(Scalar::U8), error, tag, n)
                .unwrap();
            let yes = self.new_block(&[]);
            let no = self.new_block(&[]);
            self.runtime_branch(on, yes, no, n);
            self.start(yes);
            self.inst(Inst::SetCase { address: to, case }, n);
            self.jump(join, &[], n);
            self.start(no);
        }
        self.inst(
            Inst::SetCase {
                address: to,
                case: 2,
            },
            n,
        );
        self.runtime_store(
            to,
            &[Step::CaseField { case: 2, field: 0 }],
            Ty::Scalar(Scalar::U32),
            code,
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
    }
}
