use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn runtime_read_only_dir(&mut self, dir: ValueId, n: NodeId) -> Option<ValueId> {
        let ty = Ty::Scalar(Scalar::U64);
        let rights = self.konst(ty, hirsel_core_ids::host_op::DIR_READ_ONLY, n)?;
        let output = self.value(ty);
        self.inst(
            Inst::Binary {
                result: output,
                op: BinaryOp::BitOr,
                left: dir,
                right: rights,
                fail: None,
            },
            n,
        );
        Some(output)
    }

    pub(super) fn runtime_service(
        &mut self,
        op: HostOp,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let mut args: Vec<_> = vals
            .iter()
            .map(|value| value.map(Arg::Value))
            .collect::<Option<_>>()?;
        if op == HostOp::CompilerCheckLibraryInput {
            let receiver = vals[1]?;
            args[1] = Arg::Value(self.runtime_key(receiver, n));
            self.consume(Some(receiver), n);
        }
        if matches!(
            op,
            HostOp::PlaceLinkSend | HostOp::PlaceLinkRecv | HostOp::PlaceLinkClose
        ) {
            let word = Ty::Scalar(Scalar::U64);
            let link = self.address(
                AddressBase::Value(vals[0]?),
                &[Step::Deref, Step::Field(0)],
                PlaceTy::Value(word),
                n,
            );
            args[0] = Arg::Value(self.read_bits(link, word, n));
        }
        let [value, error, _, available] = self.runtime_row(RtOp::Host(op), &args, n)?;
        let fits = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        if op == HostOp::CompilerLibraryPipe {
            let word = Ty::Scalar(Scalar::U64);
            return self.runtime_result(
                result,
                fits,
                n,
                |cx, to, ty| {
                    let Some(pair) =
                        cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                    else {
                        return;
                    };
                    cx.runtime_store(pair, &[Step::Field(0)], word, value, n);
                    cx.runtime_store(pair, &[Step::Field(1)], word, available, n);
                },
                |_, _, _| {},
            );
        }
        self.raise_unless(fits, value, available, n);
        Some(value)
    }

    pub(super) fn runtime_stat(
        &mut self,
        ty: TyId,
        at: AddressId,
        [kind, size, modified_ns, inode]: [ValueId; 4],
        n: NodeId,
    ) {
        let Some((_, tag)) = self.net_field(ty, at, 0, n) else {
            return;
        };
        self.runtime_store(at, &[Step::Field(1)], Ty::Scalar(Scalar::U64), size, n);
        self.runtime_store(
            at,
            &[Step::Field(2)],
            Ty::Scalar(Scalar::I64),
            modified_ns,
            n,
        );
        self.runtime_store(at, &[Step::Field(3)], Ty::Scalar(Scalar::U64), inode, n);
        let join = self.new_block(&[]);
        for case in 0..3 {
            let Some(matches) = self.runtime_compare(Ty::Scalar(Scalar::U8), kind, case as u64, n)
            else {
                return;
            };
            let yes = self.new_block(&[]);
            let next = self.new_block(&[]);
            self.runtime_branch(matches, yes, next, n);
            self.start(yes);
            self.inst(Inst::SetCase { address: tag, case }, n);
            self.jump(join, &[], n);
            self.start(next);
        }
        self.inst(
            Inst::SetCase {
                address: tag,
                case: 3,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
    }

    pub(super) fn runtime_host(
        &mut self,
        op: HostOp,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let handle = if matches!(
            op,
            HostOp::Read
                | HostOp::Write
                | HostOp::ReadAt
                | HostOp::WriteAt
                | HostOp::NextEntries
                | HostOp::StatFile
                | HostOp::Close
                | HostOp::TryLock
                | HostOp::TryLockShared
                | HostOp::ZeroAt
                | HostOp::Unlock
                | HostOp::Sync
        ) {
            self.runtime_key(vals[0]?, n)
        } else {
            vals[0]?
        };
        let mut args = [Arg::Value(handle); 3];
        let len = match op {
            HostOp::Rename
            | HostOp::RenameDir
            | HostOp::ReadAt
            | HostOp::WriteAt
            | HostOp::ZeroAt => {
                args[1] = Arg::Value(vals[1]?);
                args[2] = Arg::Value(vals[2]?);
                3
            }
            HostOp::SleepUntil | HostOp::SleepUntilWall | HostOp::WaitUntil => {
                args[1] = Arg::Value(vals[1]?);
                2
            }
            HostOp::Open => {
                args[1] = Arg::Value(vals[1]?);
                args[2] = Arg::Value(self.runtime_mode(f, 2, vals[2]?, n)?);
                3
            }
            HostOp::Entries => {
                let option = self.p.fns[f].params[1].ty;
                args[1] = Arg::Value(self.runtime_optional_carrier(option, vals[1], n)?);
                2
            }
            HostOp::Read
            | HostOp::Write
            | HostOp::OpenDir
            | HostOp::NextEntries
            | HostOp::Stat
            | HostOp::Mkdir
            | HostOp::Mkdtemp
            | HostOp::Mkstemp
            | HostOp::Remove
            | HostOp::RemoveTree
            | HostOp::Stdout
            | HostOp::Stderr
            | HostOp::Random => {
                args[1] = Arg::Value(vals[1]?);
                2
            }
            _ => 1,
        };
        if matches!(op, HostOp::Random | HostOp::Stopped) {
            return self.runtime_host_void(op, &args[..len], n);
        }
        if op == HostOp::Close {
            // Explicit close consumes on error and pre-issue cancellation too;
            // failure cleanup must not close the same key a second time.
            self.consume(vals[0], n);
        }
        let stat = matches!(op, HostOp::Stat | HostOp::StatFile);
        let (value, error, code, written, metadata) = if stat {
            let [value, error, code, time, kind, inode] =
                self.runtime_outputs(RtOp::Host(op), &args[..len], n)?;
            (value, error, code, time, Some([kind, value, time, inode]))
        } else {
            let [value, error, code, written] =
                self.runtime_row(RtOp::Host(op), &args[..len], n)?;
            (value, error, code, written, None)
        };
        if matches!(op, HostOp::WallMs | HostOp::MonoNs | HostOp::BootNs) {
            return Some(value);
        }
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        if op == HostOp::WaitUntil {
            return self.runtime_result(
                result,
                ok,
                n,
                |_, _, _| {},
                |cx, to, ty| {
                    if let Some(at) =
                        cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                    {
                        cx.runtime_case_payload(at, 0, UNIT, None, n);
                    }
                },
            );
        }
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| match op {
                HostOp::Open | HostOp::Entries | HostOp::Mkstemp => {
                    if let Some(to) =
                        cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                    {
                        cx.runtime_store(to, &[], u64t, value, n);
                    }
                }
                HostOp::Read
                | HostOp::ReadAt
                | HostOp::Mkdtemp
                | HostOp::Random
                | HostOp::OpenDir
                | HostOp::NextEntries => cx.runtime_case_payload(to, 0, ty, Some(value), n),
                HostOp::Stat | HostOp::StatFile => {
                    if let Some(at) =
                        cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                    {
                        cx.runtime_stat(ty, at, metadata.unwrap(), n);
                    }
                }
                HostOp::TryLock
                | HostOp::TryLockShared
                | HostOp::ZeroExtension
                | HostOp::DirWindowsBacked => {
                    if let Some(boolean) = cx.runtime_nonzero(u64t, value, n) {
                        cx.runtime_case_payload(to, 0, ty, Some(boolean), n);
                    }
                }
                _ => {}
            },
            |cx, to, ty| {
                if let Some(to) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    if matches!(
                        op,
                        HostOp::Write | HostOp::WriteAt | HostOp::Stdout | HostOp::Stderr
                    ) {
                        cx.runtime_write_error(to, ty, written, error, code, n);
                    } else {
                        cx.runtime_io_error(to, error, code, n);
                    }
                }
            },
        )
    }

    pub(super) fn runtime_key(&mut self, value: ValueId, n: NodeId) -> ValueId {
        let u64t = Ty::Scalar(Scalar::U64);
        let at = self.address(AddressBase::Value(value), &[], PlaceTy::Value(u64t), n);
        self.read_bits(at, u64t, n)
    }
}
