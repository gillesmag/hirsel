use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn runner_operation(
        &mut self,
        binding: u16,
        f: usize,
        types: &[TyId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        if binding == u16::MAX - 9 {
            let output = self.runtime_type(result, n)?;
            let out = self.new_slot(PlaceTy::Declared(output), n);
            let descriptor = vals.first().copied().flatten()?;
            let word = Ty::Scalar(Scalar::U64);
            let descriptor = match self.b.values[descriptor.index()] {
                Ty::Ptr(_) => {
                    let bits = self.value(word);
                    self.inst(
                        Inst::Convert {
                            result: bits,
                            flag: None,
                            operand: descriptor,
                            mode: ConvertMode::PtrToInt,
                        },
                        n,
                    );
                    bits
                }
                ty if ty == word => descriptor,
                _ => return None,
            };
            self.runtime_row(
                RtOp::InstalledBindings { output },
                &[Arg::Address(out), Arg::Value(descriptor)],
                n,
            )?;
            return Some(Some(self.pointer(out, n)));
        }
        if binding == binding::ADOPT_BINDINGS {
            let output = self.runtime_type(result, n)?;
            let out = self.new_slot(PlaceTy::Declared(output), n);
            self.runtime_row(
                RtOp::AdoptBindings { output },
                &[
                    Arg::Address(out),
                    Arg::Value(vals[0]?),
                    Arg::Value(vals[1]?),
                ],
                n,
            )?;
            return Some(Some(self.pointer(out, n)));
        }
        if binding == binding::RELEASE_BINDINGS {
            self.runtime_row(RtOp::ReleaseBindings, &[Arg::Value(vals[0]?)], n)?;
            return Some(None);
        }
        if let Some(operation) = binding::runner_call(binding) {
            use hirsel_core_ids::binding::BindingOperation as Op;
            let output = self.runtime_type(result, n)?;
            let out = self.new_slot(PlaceTy::Declared(output), n);
            let mut args = vec![
                Arg::Address(out),
                Arg::Value(vals[0]?),
                Arg::Value(vals[1]?),
            ];
            let mut places = Vec::new();
            for (param, &value) in self.p.fns[f].params.iter().zip(vals).skip(2) {
                let ty = subst(&mut self.t, param.ty, types);
                let (id, address) = self.runtime_place(ty, value, n)?;
                places.push(id);
                args.push(Arg::Address(address));
            }
            let op = match (operation, places.as_slice()) {
                (Op::Compute, &[input]) => RtOp::RunnerCompute { output, input },
                (Op::Granted, &[input]) => RtOp::RunnerGranted { output, input },
                (Op::Query, &[declarations, input]) => RtOp::RunnerQuery {
                    output,
                    declarations,
                    input,
                },
                (Op::TransactLocal, &[draft, indexes, input]) => RtOp::RunnerTransactLocal {
                    output,
                    draft,
                    indexes,
                    input,
                },
                (Op::TransactServe, &[draft, indexes, input]) => RtOp::RunnerTransactServe {
                    output,
                    draft,
                    indexes,
                    input,
                },
                (Op::TransactResume, &[draft, indexes, input]) => RtOp::RunnerTransactResume {
                    output,
                    draft,
                    indexes,
                    input,
                },
                (Op::TransactTrigger, &[draft, indexes, input]) => RtOp::RunnerTransactTrigger {
                    output,
                    draft,
                    indexes,
                    input,
                },
                (Op::TransactAttempt, &[draft, indexes, input]) => RtOp::RunnerTransactAttempt {
                    output,
                    draft,
                    indexes,
                    input,
                },
                (Op::FencedAttempt, &[draft, indexes, input]) => RtOp::RunnerFencedAttempt {
                    output,
                    draft,
                    indexes,
                    input,
                },
                _ => {
                    self.gap(n, "Runner binding declaration has the wrong operand count");
                    return Some(None);
                }
            };
            // A1 cleanup: the granted adapter owns the job from entry (T2.3), so the
            // call's failure edge does not clean it again.
            if operation == Op::Granted {
                self.consume(vals[2], n);
            }
            self.runtime_row(op, &args, n)?;
            return Some(Some(self.pointer(out, n)));
        }
        if binding == u16::MAX - 8 {
            let version = u64::from(hirsel_core_ids::launch::DESCRIBE_VERSION);
            return Some(Some(self.konst(Ty::Scalar(Scalar::U32), version, n)?));
        }
        if binding == u16::MAX - 6 {
            let [kind, limit, ..] = self.runtime_row(RtOp::ByteGrant { current: true }, &[], n)?;
            let ty = self.runtime_type(result, n)?;
            let out = self.new_slot(PlaceTy::Declared(ty), n);
            let word = Ty::Scalar(Scalar::U64);
            self.runtime_store(out, &[Step::Field(0)], word, kind, n);
            self.runtime_store(out, &[Step::Field(1)], word, limit, n);
            return Some(Some(self.pointer(out, n)));
        }
        if (u16::MAX - 5..=u16::MAX - 3).contains(&binding) {
            return self.startup_handle(binding, result, n);
        }
        if let Some(role @ 0..=4) = binding::INGRESS_SESSION.checked_sub(binding) {
            let u = Ty::Scalar(Scalar::U64);
            let transfer = match role {
                0 => self.konst(u, 0, n)?,
                _ => vals[0]?,
            };
            let role = self.konst(u, u64::from(role), n)?;
            let [handle, ..] = self.runtime_row(
                RtOp::IngressRight,
                &[Arg::Value(transfer), Arg::Value(role)],
                n,
            )?;
            return self.optional_handle(handle, result, n);
        }
        if let Some(what @ 0..=1) = binding::SECRET_RIGHT.checked_sub(binding) {
            // After the five ingress roles, 5 reads the Secret and 6 reads its label.
            let what = self.konst(Ty::Scalar(Scalar::U64), 5 + u64::from(what), n)?;
            let [word, ..] = self.runtime_row(
                RtOp::IngressRight,
                &[Arg::Value(vals[0]?), Arg::Value(what)],
                n,
            )?;
            // The label is the word; the `Secret` is a holder when the word is not zero.
            return match binding == binding::SECRET_RIGHT {
                true => self.optional_handle(word, result, n),
                false => Some(Some(word)),
            };
        }
        if binding == binding::LIFECYCLE_CLOCK_EPOCH {
            let integer = Ty::Scalar(Scalar::U64);
            let role = self.konst(integer, hirsel_core_ids::launch::LIFECYCLE_CLOCK_EPOCH, n)?;
            let clock = vals[0]?;
            let [origin, ..] =
                self.runtime_row(RtOp::SeatRight, &[Arg::Value(clock), Arg::Value(role)], n)?;
            return Some(Some(origin));
        }
        if matches!(
            binding,
            binding::HUB_PLACES_SESSION | binding::LAUNCH_HAS_PLACES
        ) {
            use hirsel_core_ids::launch::{HUB_PLACES_RIGHT, PLACES_ENABLED_RIGHT};
            let integer = Ty::Scalar(Scalar::U64);
            let session = binding == binding::HUB_PLACES_SESSION;
            let (index, role) = if session {
                (vals[0]?, HUB_PLACES_RIGHT)
            } else {
                (self.konst(integer, 0, n)?, PLACES_ENABLED_RIGHT)
            };
            let role = self.konst(integer, role, n)?;
            let [word, ..] =
                self.runtime_row(RtOp::SeatRight, &[Arg::Value(index), Arg::Value(role)], n)?;
            return if session {
                self.optional_handle(word, result, n)
            } else {
                Some(Some(self.runtime_nonzero(integer, word, n)?))
            };
        }
        if let Some(kind @ 0..=9) = binding::SEAT_RIGHT.checked_sub(binding) {
            let integer = Ty::Scalar(Scalar::U64);
            // 9 is a launch credential right by its label.
            let index = if matches!(kind, 3 | 4 | 7 | 8 | 9) {
                vals[0]?
            } else {
                self.konst(integer, 0, n)?
            };
            let role = self.konst(integer, u64::from(kind), n)?;
            let [word, ..] =
                self.runtime_row(RtOp::SeatRight, &[Arg::Value(index), Arg::Value(role)], n)?;
            return match kind {
                3 | 4 | 7 | 8 => Some(Some(word)),
                2 => {
                    let has_handle = self.runtime_nonzero(integer, word, n)?;
                    Some(self.runtime_result(
                        result,
                        has_handle,
                        n,
                        |cx, to, ty| {
                            if let Some(at) = cx.runtime_field(
                                to,
                                &[Step::CaseField { case: 1, field: 0 }],
                                ty,
                                n,
                            ) {
                                cx.runtime_store(at, &[Step::Field(0)], integer, word, n);
                            }
                        },
                        |_, _, _| {},
                    ))
                }
                _ => self.optional_handle(word, result, n),
            };
        }
        if matches!(u16::MAX - binding, 2 | 22) {
            let op = if binding == u16::MAX - 2 {
                RtOp::DescribeEmit
            } else {
                RtOp::ClassInstallReply
            };
            return Some(
                self.runtime_row(op, &[Arg::Value(vals[0]?)], n)
                    .map(|v| v[0]),
            );
        }
        if matches!(u16::MAX - binding, 1 | 7 | 21 | 23) {
            let view = self.runtime_type(result, n)?;
            let output = self.new_slot(PlaceTy::Declared(view), n);
            let op = match u16::MAX - binding {
                1 => RtOp::LaunchTarget { view },
                7 => RtOp::ServingFields { view },
                23 => RtOp::PrepareFields { view },
                _ => RtOp::ClassInstallFields { view },
            };
            self.runtime_row(op, &[Arg::Address(output)], n)?;
            return Some(Some(self.pointer(output, n)));
        }
        if binding == u16::MAX {
            return Some(
                self.runtime_row(
                    RtOp::LaunchWord,
                    &[Arg::Value(vals[0]?), Arg::Value(vals[1]?)],
                    n,
                )
                .map(|v| v[0]),
            );
        }
        None
    }

    fn startup_handle(&mut self, binding: u16, result: TyId, n: NodeId) -> Option<Option<ValueId>> {
        let operation = match u16::MAX - binding {
            3 => RtOp::LifecycleSession,
            4 => RtOp::StartupScratch,
            5 => RtOp::FrontSession,
            _ => return None,
        };
        let [handle, ..] = self.runtime_row(operation, &[], n)?;
        self.optional_handle(handle, result, n)
    }

    fn optional_handle(
        &mut self,
        handle: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        let u = Ty::Scalar(Scalar::U64);
        let has_handle = self.runtime_nonzero(u, handle, n)?;
        Some(self.runtime_result(
            result,
            has_handle,
            n,
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_store(at, &[], u, handle, n);
                }
            },
            |_, _, _| {},
        ))
    }
}
