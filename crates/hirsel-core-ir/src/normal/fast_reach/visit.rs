use super::*;

impl FastReachState<'_, '_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn visit_inst(
        &mut self,
        body: &Body,
        inst: &Inst,
        bepoch: u32,
        slots_seen: &mut [u32],
        addrs_seen: &mut [u32],
        calls_seen: &mut [u32],
        on_runtime: &mut impl FnMut(RtOp),
    ) {
        match inst {
            Inst::ReadStatic { data, .. } => self.visit_static(data.index()),
            Inst::FunctionRef { function, .. } => self.queue_func(function.index()),
            Inst::DescriptorRef {
                function, spawn, ..
            } => {
                self.queue_func(function.index());
                if let Some(spawn) = *spawn {
                    self.visit_type(spawn.x.index(), false);
                    self.visit_type(spawn.r.index(), false);
                }
            }
            Inst::Address { address, .. }
            | Inst::Read { address, .. }
            | Inst::Store { address, .. }
            | Inst::Pointer { address, .. }
            | Inst::Case { address, .. }
            | Inst::SetCase { address, .. } => {
                self.visit_address(body, *address, bepoch, slots_seen, addrs_seen);
            }
            Inst::FrameAdmit { storage, .. }
            | Inst::FrameActive { storage, .. }
            | Inst::FrameRefund { storage } => {
                self.visit_address(body, *storage, bepoch, slots_seen, addrs_seen);
            }
            Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
                self.visit_slot(body, *slot, bepoch, slots_seen);
            }
            Inst::Call { call } => self.visit_call(
                body, *call, bepoch, slots_seen, addrs_seen, calls_seen, on_runtime,
            ),
            Inst::Alloc {
                kind: AllocKind::Own { edge },
                place,
                ..
            } => {
                self.visit_field_refs(edge, false);
                if let AllocPlace::LentFrame(a) = *place {
                    self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
                }
            }
            Inst::Alloc {
                kind: AllocKind::Environment { ty } | AllocKind::Resource { ty, .. },
                place,
                ..
            } => {
                self.visit_type(ty.index(), false);
                if let AllocPlace::LentFrame(a) = *place {
                    self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
                }
            }
            Inst::Alloc { place, .. } => {
                if let AllocPlace::LentFrame(a) = *place {
                    self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
                }
            }
            Inst::Drop { address, ty, .. } => {
                self.visit_address(body, *address, bepoch, slots_seen, addrs_seen);
                self.visit_type(ty.index(), false);
            }
            Inst::SeqPush {
                carrier: x,
                from: y,
            }
            | Inst::SeqPop { carrier: x, to: y }
            | Inst::Exchange { a: x, b: y } => {
                self.visit_address(body, *x, bepoch, slots_seen, addrs_seen);
                self.visit_address(body, *y, bepoch, slots_seen, addrs_seen);
            }
            Inst::SeqTruncate { carrier, .. } => {
                self.visit_address(body, *carrier, bepoch, slots_seen, addrs_seen);
            }
            Inst::Closure { to, .. } => {
                self.visit_address(body, *to, bepoch, slots_seen, addrs_seen);
            }
            Inst::Carrier { to, kind } => {
                self.visit_address(body, *to, bepoch, slots_seen, addrs_seen);
                match *kind {
                    CarrierKind::Slice { from, .. }
                    | CarrierKind::Column { from, .. }
                    | CarrierKind::MapGroups { from }
                    | CarrierKind::LocatorWindow { from }
                    | CarrierKind::FrozenView { from } => {
                        self.visit_address(body, from, bepoch, slots_seen, addrs_seen);
                    }
                    CarrierKind::Frame { storage, .. } => {
                        self.visit_address(body, storage, bepoch, slots_seen, addrs_seen);
                    }
                    CarrierKind::Static { data, .. }
                    | CarrierKind::StaticLocator { data, .. }
                    | CarrierKind::StaticComputed { data } => {
                        self.visit_static(data.index());
                    }
                    CarrierKind::Empty
                    | CarrierKind::MapStrongEmpty
                    | CarrierKind::Block { .. }
                    | CarrierKind::DescriptorIdentity { .. }
                    | CarrierKind::DescriptorRevision { .. } => {}
                }
            }
            Inst::Release { ty, .. } | Inst::CompactWidth { ty, .. } => {
                self.visit_type(ty.index(), false);
            }
            Inst::LayoutConst { query, .. } => match query {
                LayoutQuery::FieldSize(field) | LayoutQuery::FrameCapacity(field) => {
                    self.visit_field_refs(field, false);
                }
                LayoutQuery::HeldSize(ty) | LayoutQuery::BlockSize { ty, .. } => {
                    self.visit_type(ty.index(), false);
                }
                LayoutQuery::Target => {}
            },
            Inst::Const { .. }
            | Inst::Unary { .. }
            | Inst::Binary { .. }
            | Inst::Compare { .. }
            | Inst::Convert { .. }
            | Inst::IntArith { .. }
            | Inst::MulAdd { .. }
            | Inst::ScalarUnary { .. }
            | Inst::UpdateMask { .. }
            | Inst::Free { .. }
            | Inst::Copy { .. }
            | Inst::Grow { .. }
            | Inst::RegionOpen { .. }
            | Inst::RegionClose { .. }
            | Inst::Trim { .. }
            | Inst::LimitEnter { .. }
            | Inst::LimitExit
            | Inst::Share { .. }
            | Inst::TryUnwrap { .. }
            | Inst::Step { .. }
            | Inst::PromoteFrame { .. }
            | Inst::Simd { .. }
            | Inst::PutLanes { .. }
            | Inst::BuiltinUse { .. }
            | Inst::Move { .. }
            | Inst::Prefetch { .. }
            | Inst::StackCheck { .. }
            | Inst::LoopIteration
            | Inst::SimdTernary { .. }
            | Inst::SimdShuffle { .. }
            | Inst::SimdExtract { .. } => {}
        }
    }
}

impl FastReachState<'_, '_> {
    fn visit_call(
        &mut self,
        body: &Body,
        call: CallId,
        bepoch: u32,
        slots_seen: &mut [u32],
        addrs_seen: &mut [u32],
        calls_seen: &mut [u32],
        on_runtime: &mut impl FnMut(RtOp),
    ) {
        let idx = call.index();
        if calls_seen[idx] == bepoch {
            return;
        }
        calls_seen[idx] = bepoch;
        let c = &body.calls[idx];
        match c.callee {
            Callee::Direct(f) => self.queue_func(f.index()),
            Callee::Indirect(_) | Callee::PackExport(_) => {}
            Callee::Closure(a) => self.visit_address(body, a, bepoch, slots_seen, addrs_seen),
            Callee::Runtime(op) => {
                on_runtime(op);
                self.visit_rtop(op);
            }
        }
        self.visit_sig(c.signature.index(), false);
        for arg in c.args.get(&body.pools.args).unwrap() {
            if let Arg::Address(a) = *arg {
                self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
            }
        }
    }

    fn visit_rtop(&mut self, op: RtOp) {
        match op {
            RtOp::Spawn { x, r }
            | RtOp::SpawnUnit { x, r }
            | RtOp::SpawnUnitOn { x, r }
            | RtOp::Transfer { x, r } => {
                self.visit_type(x.index(), false);
                self.visit_type(r.index(), false);
            }
            RtOp::Join { r } | RtOp::TryJoin { r } => self.visit_type(r.index(), false),
            RtOp::ChannelNew { item }
            | RtOp::Send { item }
            | RtOp::TrySend { item }
            | RtOp::Receive { item }
            | RtOp::ReceiveUntil { item }
            | RtOp::TryReceive { item }
            | RtOp::LatestNew { item }
            | RtOp::LatestPublish { item }
            | RtOp::LatestRead { item }
            | RtOp::PostedNew { item }
            | RtOp::PostedPublish { item }
            | RtOp::PostedRead { item }
            | RtOp::PostedReadIfNewer { item }
            | RtOp::ConnNew { item }
            | RtOp::ConnSend { item }
            | RtOp::ConnTrySend { item }
            | RtOp::ConnReceive { item }
            | RtOp::ConnTryReceive { item }
            | RtOp::ConnReceiveUntil { item }
            | RtOp::SharedNew { item }
            | RtOp::SharedShare { item }
            | RtOp::SharedRelease { item }
            | RtOp::ReceiveRec { item }
            | RtOp::HeldNew { item }
            | RtOp::HeldTake { item }
            | RtOp::ResourceOrigin { item } => self.visit_type(item.index(), false),
            RtOp::GluePush { frame } | RtOp::GluePop { frame } => {
                self.visit_type(frame.index(), false)
            }
            RtOp::LaunchTarget { view }
            | RtOp::ServingFields { view }
            | RtOp::PrepareFields { view }
            | RtOp::ClassInstallFields { view } => {
                self.visit_type(view.index(), false);
            }
            RtOp::WriterPush { input: output }
            | RtOp::WriterLast { output }
            | RtOp::WriterCompleted { output }
            | RtOp::InstalledBindings { output }
            | RtOp::AdoptBindings { output } => {
                self.visit_type(output.index(), false);
            }
            RtOp::WriterAppend { callback: row }
            | RtOp::WriterCloseSequence { row }
            | RtOp::WriterEmitPlain { input: row }
            | RtOp::WriterCase { row, .. }
            | RtOp::WriterFieldScalar { row, .. }
            | RtOp::WriterFinishRecord { row, .. }
            | RtOp::CloneLocator { row } => self.visit_type(row.index(), false),
            RtOp::BuildStream {
                callback: input,
                output,
            }
            | RtOp::FinishBuilder { input, output, .. }
            | RtOp::SealBuilder { input, output }
            | RtOp::FreezeSpan { input, output }
            | RtOp::LocatorElement { input, output }
            | RtOp::LocatorStep { input, output }
            | RtOp::SeqIndexElement { input, output }
            | RtOp::LocatorField { input, output, .. }
            | RtOp::WriterField {
                row: output,
                callback: input,
                ..
            }
            | RtOp::WriterFieldValue {
                row: output, input, ..
            }
            | RtOp::SequenceOffsets { input, output }
            | RtOp::WriterPlain { input, output, .. }
            | RtOp::TextCopyIn { output, input }
            | RtOp::RunnerCompute { output, input }
            | RtOp::RunnerGranted { output, input } => {
                self.visit_type(output.index(), false);
                self.visit_type(input.index(), false);
            }
            RtOp::RunnerTransactLocal {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactServe {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactResume {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactTrigger {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactAttempt {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerFencedAttempt {
                output,
                draft,
                indexes,
                input,
            } => {
                self.visit_type(output.index(), false);
                self.visit_type(draft.index(), false);
                self.visit_type(indexes.index(), false);
                self.visit_type(input.index(), false);
            }
            RtOp::RunnerQuery {
                output,
                declarations,
                input,
            } => {
                self.visit_type(output.index(), false);
                self.visit_type(declarations.index(), false);
                self.visit_type(input.index(), false);
            }
            RtOp::ByteCapacity { carrier } => self.visit_type(carrier.index(), false),
            RtOp::DataDecode {
                witness,
                bytes,
                output,
            } => {
                self.visit_type(witness.index(), false);
                self.visit_type(bytes.index(), false);
                self.visit_type(output.index(), false);
            }
            RtOp::Returnable(wait) => match wait {
                Wait::Host(_) => {}
                Wait::Join { r } => self.visit_type(r.index(), false),
                Wait::ConnSend { item } | Wait::ConnReceive { item } => {
                    self.visit_type(item.index(), false);
                }
            },
            RtOp::Cancel
            | RtOp::Widen
            | RtOp::GiveBack
            | RtOp::CheckCancel
            | RtOp::ChannelDepth
            | RtOp::ChannelSender
            | RtOp::LatestHandle
            | RtOp::PostedReader
            | RtOp::ConnClient
            | RtOp::SecretShare
            | RtOp::CoresAvailable
            | RtOp::CoresSplit
            | RtOp::DestId
            | RtOp::CompareBytes
            | RtOp::MapHashBytes
            | RtOp::MapHashWord
            | RtOp::MapHashStart
            | RtOp::MapHashAddWord
            | RtOp::MapHashAddBytes
            | RtOp::MapHashFinish
            | RtOp::MapPlaceWord
            | RtOp::MapPlaceBytes
            | RtOp::MapStrongWord
            | RtOp::MapStrongBytes
            | RtOp::MapStrongStart
            | RtOp::Sha256Blocks
            | RtOp::Sha512Blocks
            | RtOp::FailCauses
            | RtOp::GuestExit
            | RtOp::GuestTrap
            | RtOp::CauseNext
            | RtOp::CauseValue
            | RtOp::ArgsLen
            | RtOp::ArgsGet
            | RtOp::Host(_)
            | RtOp::IsolateEnter
            | RtOp::IsolateLeave
            | RtOp::IsolateCatch
            | RtOp::StepEnter
            | RtOp::WriterEmitLeaf(_)
            | RtOp::WriterCloseText
            | RtOp::WriterScalar
            | RtOp::StepRemaining
            | RtOp::StepEnterClamped
            | RtOp::StepLeave
            | RtOp::StepCatch
            | RtOp::WorkSteps
            | RtOp::ByteGrant { .. }
            | RtOp::LaunchWord
            | RtOp::ClassInstallReply
            | RtOp::DescribeEmit
            | RtOp::Flow(_)
            | RtOp::Sha1Blocks
            | RtOp::ZeroBytes
            | RtOp::Xxh3Short
            | RtOp::Xxh3Stripes
            | RtOp::Xxh3Blocks
            | RtOp::LifecycleSession
            | RtOp::StartupScratch
            | RtOp::FrontSession
            | RtOp::IngressRight
            | RtOp::SeatRight
            | RtOp::ReleaseBindings
            | RtOp::Crc32
            | RtOp::Crc32c
            | RtOp::Crc64Nvme
            | RtOp::CtBarrier
            | RtOp::TryAesRound
            | RtOp::TryClmul
            | RtOp::TelemetryEmit
            | RtOp::TelemetryOpen
            | RtOp::TelemetryClose
            | RtOp::TelemetryAdd
            | RtOp::TelemetryDrain
            | RtOp::TelemetryCell
            | RtOp::ProfMark
            | RtOp::ProfLink
            | RtOp::ProfUnitState
            | RtOp::ProfCount
            | RtOp::Mldsa65Verify
            | RtOp::Argon2id
            | RtOp::FrameRecord(_)
            | RtOp::Sha1Compress
            | RtOp::GlueMark
            | RtOp::GlueCut
            | RtOp::Closed(_)
            | RtOp::CodeBind
            | RtOp::CodeLoad
            | RtOp::CodeShare
            | RtOp::CodeSlotNew
            | RtOp::CodeActivate
            | RtOp::CodeDispatchBegin
            | RtOp::CodeDispatchEnd
            | RtOp::StaticString
            | RtOp::StaticFrozen
            | RtOp::DropStaticStrings
            | RtOp::ShareStaticFrozen
            | RtOp::ReleaseStaticBytes
            | RtOp::CodeIdentity
            | RtOp::CodeRevision
            | RtOp::StepRoom
            | RtOp::StepPaid => {}
        }
    }
}
