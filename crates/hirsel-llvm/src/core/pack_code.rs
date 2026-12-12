//! PACK-14/15 typed export ABI and runtime row emission for LLVM.
use super::abi::Return;
use super::storage::zeroext;
use super::*;

const P: Ty = RAW_PTR;
const U: Ty = Ty::Scalar(Scalar::U64);
const K: Ty = Ty::Scalar(Scalar::U8);

impl Return {
    /// PACK-15 typed export ABI: `(ctx, result_place, lowered_args...) -> zeroext i8`,
    /// no scalar-record rewrites, no `OkResult` splitting, no `sret`, no trailing caller site.
    pub fn pack_export(target: hirsel_core_layout::Target) -> Self {
        Self::on_target(target, &[Ty::Scalar(Scalar::U8)])
    }

    pub fn pack_export_parameters(
        &self,
        sig: &Signature,
        facts: bool,
        extent: impl Fn(PlaceTy) -> u64,
    ) -> (Vec<Parameter>, Vec<Local>) {
        debug_assert!(
            sig.results.is_empty(),
            "PACK-15 export signatures carry non-ZST results through dest"
        );
        let mut params = vec![
            Parameter::task_context(),
            Parameter {
                noalias: facts && sig.dest.is_some(),
                ..Parameter::plain(Type::Ptr)
            },
        ];
        let mut locals = vec![Local::CONTEXT, Local::DEST];
        for (i, p) in sig.params.iter().enumerate() {
            params.push(match p {
                Param::Value(t) => self.value_parameter(*t),
                Param::Own(pt) | Param::Borrow { pt, .. } => self.value_parameter(Ty::Ptr(*pt)),
                Param::Address { loan, place } if facts => Parameter {
                    // PACK-15 explicitly permits overlapping frozen `view` places at the
                    // same address; only exclusive loans (`mut` / `take`) carry `noalias`.
                    noalias: *loan != Loan::View,
                    dereferenceable: extent(*place),
                    readonly: *loan == Loan::View,
                    ..Parameter::plain(Type::Ptr)
                },
                Param::Address { .. } => Type::Ptr.into(),
            });
            locals.push(Local::Param(i));
        }
        (params, locals)
    }
}

impl FunctionEmitter<'_> {
    pub(super) fn read_code(&mut self, p: Value, mode: ReadMode) -> Value {
        let at = self.cast(Cast::PtrToInt, &Type::Ptr, &p, &Type::I64);
        // Static Code handles tag the descriptor in bit zero. Both the load
        // and the relative add must use the untagged address.
        let (p, at) = if mode == ReadMode::PackEntry {
            let at = self.bin(Binary::And, &Type::I64, &at, &int(-2));
            (self.cast(Cast::IntToPtr, &Type::I64, &at, &Type::Ptr), at)
        } else {
            (p, at)
        };
        let distance = self.load(&Type::I64, &p, 8);
        let code = self.bin(Binary::Add, &Type::I64, &at, &distance);
        self.cast(Cast::IntToPtr, &Type::I64, &code, &Type::Ptr)
    }

    pub(super) fn pack_export_call(&mut self, v: ValueId, site: &CallSite) -> Result<()> {
        let sig = &self.module.signatures[site.signature.index()];
        let abi = Return::pack_export(self.abi.target);
        let actual = site.args.get(&self.body.pools.args).unwrap();
        let mut args = vec![ptr(CONTEXT)];
        let rest = if sig.dest.is_some() {
            let Arg::Address(dest) = actual[0] else {
                unreachable!(
                    "a verified destination-passing pack call supplies the destination as its first address argument"
                )
            };
            args.push(ptr(self.address(dest)));
            &actual[1..]
        } else {
            args.push(ptr(Value::Null));
            actual
        };
        for &a in rest {
            match a {
                Arg::Address(a) => args.push(ptr(self.address(a))),
                Arg::Value(v) => {
                    let x = self.numeric(v);
                    args.push((abi.value_parameter(self.vty(v)), x));
                }
            }
        }
        let callee = self.numeric(v);
        let mut values = self.invoke(&abi, &callee, args, &self.site_attrs(site));
        let status = values.pop().unwrap();
        let failed = self.cmp(Predicate::Ne, &Type::I8, &status, &int(0));
        self.branch_failure(&failed, site.fail, None);
        Ok(())
    }

    pub(super) fn pack_code_op(&mut self, op: RtOp, args: &[Value]) -> Vec<Value> {
        let p = |v: &Value| ptr(v.clone());
        let u = |v: &Value| word(v.clone());
        match op {
            RtOp::InstalledBindings { output } => {
                let hash = self.module.abi_closure(output).hash.0;
                let mut operands = vec![ptr(CONTEXT), p(&args[0]), u(&args[1])];
                operands.extend(
                    hash.as_chunks::<8>()
                        .0
                        .iter()
                        .map(|bytes| word(int(u64::from_le_bytes(*bytes)))),
                );
                self.native_call(hirsel_core_installed_bindings, &[K], &operands)
            }
            RtOp::AdoptBindings { .. } => self.native_call(
                hirsel_core_adopt_bindings,
                &[K],
                &[ptr(CONTEXT), p(&args[0]), u(&args[1]), u(&args[2])],
            ),
            RtOp::ReleaseBindings => self.native_call(
                hirsel_core_release_bindings,
                &[],
                &[ptr(CONTEXT), u(&args[0])],
            ),
            RtOp::RunnerCompute { .. }
            | RtOp::RunnerGranted { .. }
            | RtOp::RunnerQuery { .. }
            | RtOp::RunnerTransactLocal { .. }
            | RtOp::RunnerTransactServe { .. }
            | RtOp::RunnerTransactResume { .. }
            | RtOp::RunnerTransactTrigger { .. }
            | RtOp::RunnerTransactAttempt { .. }
            | RtOp::RunnerFencedAttempt { .. } => {
                let mut operands = vec![ptr(CONTEXT), p(&args[0]), u(&args[1]), u(&args[2])];
                operands.extend(args[3..].iter().map(p));
                self.native_call(op.binding_operation().unwrap().symbol(), &[K], &operands)
            }
            RtOp::IngressRight => self.native_call(
                hirsel_core_ingress_right,
                &[U],
                &[ptr(CONTEXT), u(&args[0]), u(&args[1])],
            ),
            RtOp::SeatRight => self.native_call(
                hirsel_core_seat_right,
                &[U],
                &[ptr(CONTEXT), u(&args[0]), u(&args[1])],
            ),
            RtOp::FrontSession => {
                self.native_call(hirsel_core_front_session, &[U], &[ptr(CONTEXT)])
            }
            RtOp::ServingFields { .. }
            | RtOp::PrepareFields { .. }
            | RtOp::ClassInstallFields { .. } => self.native_call(
                if matches!(op, RtOp::PrepareFields { .. }) {
                    hirsel_core_prepare_fields
                } else if matches!(op, RtOp::ClassInstallFields { .. }) {
                    hirsel_core_class_install_fields
                } else {
                    hirsel_core_serving_fields
                },
                &[],
                &[ptr(CONTEXT), p(&args[0])],
            ),
            RtOp::LifecycleSession => {
                self.native_call(hirsel_core_lifecycle_session, &[U], &[ptr(CONTEXT)])
            }
            RtOp::StartupScratch => {
                self.native_call(hirsel_core_startup_scratch, &[U], &[ptr(CONTEXT)])
            }
            RtOp::CodeBind => self.native_call(hirsel_core_code_bind, &[P], &[p(&args[0])]),
            RtOp::CodeLoad => self.native_call(
                hirsel_core_code_load,
                &[K],
                &[
                    u(&args[0]),
                    p(&args[1]),
                    p(&args[2]),
                    p(&args[3]),
                    zeroext(Type::I8, args[4].clone()),
                    p(&args[5]),
                    p(&args[6]),
                    p(&args[7]),
                ],
            ),
            RtOp::CodeShare => self.native_call(hirsel_core_code_share, &[P], &[p(&args[0])]),
            RtOp::CodeSlotNew => self.native_call(hirsel_core_code_slot_new, &[P], &[u(&args[0])]),
            RtOp::CodeActivate => self.native_call(
                hirsel_core_code_activate,
                &[K],
                &[p(&args[0]), u(&args[1]), p(&args[2]), p(&args[3])],
            ),
            RtOp::CodeDispatchBegin => self.native_call(
                hirsel_core_code_dispatch_begin,
                &[P],
                &[p(&args[0]), p(&args[1])],
            ),
            RtOp::CodeDispatchEnd => {
                self.native_call(hirsel_core_code_dispatch_end, &[], &[u(&args[0])])
            }
            RtOp::CodeIdentity => {
                self.native_call(hirsel_core_code_identity, &[], &[p(&args[0]), p(&args[1])])
            }
            RtOp::CodeRevision => {
                self.native_call(hirsel_core_code_revision, &[K], &[p(&args[0]), p(&args[1])])
            }
            _ => unreachable!("non-code RtOp passed to pack_code_op"),
        }
    }
}
