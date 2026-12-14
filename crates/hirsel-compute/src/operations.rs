//! Rows supported by the freestanding compute target. Adding an IR opcode requires
//! deciding its status here even when ordinary authority collection reports no grant.
use hirsel_core_ir::{AllocPlace, Body, Callee, HostOp, Inst, RtOp, Terminator};

enum Runtime {
    Plain,
    Map,
    /// The generated operation can branch to a language-failure successor.
    MayFail,
}

/// Operations outside the model have no failure proof. Other effects such as
/// physical allocation failure set an engine stop, which the dispatcher checks.
pub(crate) fn may_return_failure(op: RtOp) -> bool {
    !matches!(runtime(op), Ok(Runtime::Plain | Runtime::Map))
}

pub fn body_uses_map_key(body: &Body) -> bool {
    body.insts.iter().any(|inst| {
        let Inst::Call { call } = inst else { return false };
        matches!(body.calls[call.index()].callee, Callee::Runtime(op) if matches!(runtime(op), Ok(Runtime::Map)))
    })
}

fn packet_symbol(op: HostOp) -> Option<&'static str> {
    Some(match op {
        HostOp::ScheduleImportTraffic => "packet_import",
        HostOp::ScheduleSealer => "packet_sealer",
        HostOp::ScheduleOpener => "packet_opener",
        HostOp::ScheduleRetire => "packet_retire",
        HostOp::PacketSealInto => "packet_seal_into",
        HostOp::PacketOpenInto => "packet_open_into",
        _ => return None,
    })
}

fn packet_operation(
    op: HostOp,
    target: hirsel_core_layout::BuildTarget,
    packet_grants: bool,
) -> bool {
    target == hirsel_core_layout::BuildTarget::Wasm32
        && packet_grants
        && packet_symbol(op).is_some()
}

fn runtime(op: RtOp) -> Result<Runtime, String> {
    match op {
        // Static carriers refer to the one fixed module's own immutable data.
        // Fixed images have no pack owner to register on resource construction.
        RtOp::ResourceOrigin { .. }
        | RtOp::StaticString
        | RtOp::StaticFrozen
        | RtOp::DropStaticStrings
        | RtOp::ShareStaticFrozen
        | RtOp::ReleaseStaticBytes
        | RtOp::CompareBytes
        | RtOp::CtBarrier
        | RtOp::CauseNext
        | RtOp::CauseValue
        | RtOp::IsolateEnter
        | RtOp::IsolateLeave
        | RtOp::StepEnter
        | RtOp::StepRemaining
        | RtOp::StepEnterClamped
        | RtOp::StepLeave
        | RtOp::StepCatch
        | RtOp::ZeroBytes
        | RtOp::ByteCapacity { .. }
        | RtOp::GlueMark
        | RtOp::GluePush { .. }
        | RtOp::GluePop { .. }
        | RtOp::GlueCut
        | RtOp::Sha256Blocks
        | RtOp::Sha512Blocks
        | RtOp::Sha1Blocks
        | RtOp::Sha1Compress
        | RtOp::Xxh3Short
        | RtOp::Xxh3Stripes
        | RtOp::Xxh3Blocks
        | RtOp::DestId => Ok(Runtime::Plain),
        RtOp::WriterLast { .. }
        | RtOp::WriterCompleted { .. }
        | RtOp::WriterPush { .. }
        | RtOp::WriterCloseSequence { .. }
        | RtOp::WriterPlain { .. }
        | RtOp::BuildStream { .. }
        | RtOp::WriterAppend { .. }
        | RtOp::WriterEmitLeaf(_)
        | RtOp::WriterCloseText
        | RtOp::WriterScalar
        | RtOp::FinishBuilder { .. }
        | RtOp::LocatorElement { .. }
        | RtOp::LocatorField { .. }
        | RtOp::SequenceOffsets { .. }
        | RtOp::CloneLocator { .. }
        | RtOp::TextCopyIn { .. }
        | RtOp::SealBuilder { .. }
        | RtOp::FreezeSpan { .. }
        | RtOp::LocatorStep { .. }
        | RtOp::SeqIndexElement { .. }
        | RtOp::WriterEmitPlain { .. }
        | RtOp::WriterCase { .. }
        | RtOp::WriterField { .. }
        | RtOp::WriterFieldScalar { .. }
        | RtOp::WriterFieldValue { .. }
        | RtOp::WriterFinishRecord { .. }
        | RtOp::FailCauses
        | RtOp::IsolateCatch
        | RtOp::WorkSteps => Ok(Runtime::MayFail),
        RtOp::MapHashBytes
        | RtOp::MapHashWord
        | RtOp::MapHashStart
        | RtOp::MapHashAddWord
        | RtOp::MapHashAddBytes
        | RtOp::MapHashFinish
        | RtOp::MapPlaceWord
        | RtOp::MapPlaceBytes
        | RtOp::MapStrongWord
        | RtOp::MapStrongBytes
        | RtOp::MapStrongStart => Ok(Runtime::Map),
        RtOp::Closed(index) => {
            let name = hirsel_core_ir::CLOSED
                .get(usize::from(index))
                .copied()
                .unwrap_or("unknown closed operation");
            if matches!(name, "code.revision" | "unique.new") {
                // StaticFn revisions come from the closed link's PROG-10 rows, and
                // unique.new lowers to RtOp::DestId on the compute invocation's counter.
                Ok(Runtime::Plain)
            } else {
                Err(format!("unavailable runtime operation {name}"))
            }
        }
        RtOp::StepPaid
        | RtOp::StepRoom
        | RtOp::Spawn { .. }
        | RtOp::Join { .. }
        | RtOp::TryJoin { .. }
        | RtOp::Cancel
        | RtOp::Widen
        | RtOp::GiveBack
        | RtOp::CheckCancel
        | RtOp::ChannelNew { .. }
        | RtOp::ChannelDepth
        | RtOp::ChannelSender
        | RtOp::Send { .. }
        | RtOp::TrySend { .. }
        | RtOp::Receive { .. }
        | RtOp::ReceiveUntil { .. }
        | RtOp::TryReceive { .. }
        | RtOp::LatestNew { .. }
        | RtOp::LatestHandle
        | RtOp::ConnNew { .. }
        | RtOp::ConnClient
        | RtOp::SecretShare
        | RtOp::ConnSend { .. }
        | RtOp::ConnTrySend { .. }
        | RtOp::ConnReceive { .. }
        | RtOp::ConnTryReceive { .. }
        | RtOp::ConnReceiveUntil { .. }
        | RtOp::Argon2id
        | RtOp::SpawnUnit { .. }
        | RtOp::SpawnUnitOn { .. }
        | RtOp::CoresAvailable
        | RtOp::CoresSplit
        | RtOp::LatestPublish { .. }
        | RtOp::LatestRead { .. }
        | RtOp::PostedNew { .. }
        | RtOp::PostedReader
        | RtOp::PostedPublish { .. }
        | RtOp::PostedRead { .. }
        | RtOp::PostedReadIfNewer { .. }
        | RtOp::SharedNew { .. }
        | RtOp::SharedShare { .. }
        | RtOp::SharedRelease { .. }
        | RtOp::ArgsLen
        | RtOp::ArgsGet
        | RtOp::Host(_)
        | RtOp::ByteGrant { .. }
        | RtOp::LaunchWord
        | RtOp::LaunchTarget { .. }
        | RtOp::InstalledBindings { .. }
        | RtOp::AdoptBindings { .. }
        | RtOp::ReleaseBindings
        | RtOp::RunnerCompute { .. }
        | RtOp::RunnerGranted { .. }
        | RtOp::RunnerTransactLocal { .. }
        | RtOp::RunnerTransactServe { .. }
        | RtOp::RunnerTransactResume { .. }
        | RtOp::RunnerTransactTrigger { .. }
        | RtOp::RunnerTransactAttempt { .. }
        | RtOp::RunnerQuery { .. }
        | RtOp::RunnerFencedAttempt { .. }
        | RtOp::PrepareFields { .. }
        | RtOp::ClassInstallFields { .. }
        | RtOp::ClassInstallReply
        | RtOp::ServingFields { .. }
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
        | RtOp::DescribeEmit
        | RtOp::Flow(_)
        | RtOp::FrontSession
        | RtOp::IngressRight
        | RtOp::SeatRight
        | RtOp::LifecycleSession
        | RtOp::StartupScratch
        | RtOp::FrameRecord(_)
        | RtOp::Returnable(_)
        | RtOp::ReceiveRec { .. }
        | RtOp::Transfer { .. }
        | RtOp::CodeBind
        | RtOp::CodeLoad
        | RtOp::CodeShare
        | RtOp::CodeSlotNew
        | RtOp::CodeActivate
        | RtOp::CodeDispatchBegin
        | RtOp::CodeDispatchEnd
        | RtOp::HeldNew { .. }
        | RtOp::HeldTake { .. }
        | RtOp::DataDecode { .. }
        | RtOp::CodeIdentity
        | RtOp::CodeRevision
        | RtOp::TryAesRound
        | RtOp::TryClmul
        | RtOp::Crc32
        | RtOp::Crc32c
        | RtOp::Crc64Nvme
        | RtOp::GuestExit
        | RtOp::GuestTrap
        | RtOp::Mldsa65Verify => Err(format!("unavailable runtime operation {op:?}")),
    }
}

#[cfg(test)]
mod tests;

pub fn instruction(
    inst: &Inst,
    body: &Body,
    target: hirsel_core_layout::BuildTarget,
    packet_grants: bool,
) -> Result<(), String> {
    match inst {
        Inst::Call { call } => match body.calls[call.index()].callee {
            Callee::Direct(_) => Ok(()),
            // These pure accelerators exist only in the native compute image.
            Callee::Runtime(
                RtOp::Crc32 | RtOp::Crc32c | RtOp::Crc64Nvme | RtOp::TryAesRound | RtOp::TryClmul,
            ) if matches!(target, hirsel_core_layout::BuildTarget::Native(_)) => Ok(()),
            Callee::Runtime(RtOp::Host(op)) if packet_operation(op, target, packet_grants) => {
                Ok(())
            }
            Callee::Runtime(op) => runtime(op).map(|_| ()),
            Callee::PackExport(_) => Err("dynamic pack export".into()),
            // calls::Calls resolves the operands of executable indirect calls.
            Callee::Indirect(_) | Callee::Closure(_) => Ok(()),
        },
        Inst::Alloc { place, .. } => match place {
            AllocPlace::PrivateBytes if target == hirsel_core_layout::BuildTarget::Wasm32 => Ok(()),
            AllocPlace::PrivateBytes => {
                Err("private storage requires native mechanical erasure".into())
            }
            AllocPlace::FileBuffer | AllocPlace::FilePartner(_) => {
                Err("host file buffer allocation".into())
            }
            AllocPlace::Current
            | AllocPlace::Like(_)
            | AllocPlace::Region(_)
            | AllocPlace::LentFrame(_)
            | AllocPlace::ByteHead
            | AllocPlace::ByteTail(_)
            | AllocPlace::ConstantCharge => Ok(()),
        },
        // A plain fn(take X) item carries spawn signature metadata even when
        // called synchronously. Task operations themselves are refused above.
        Inst::Simd { .. }
        | Inst::SimdTernary { .. }
        | Inst::SimdShuffle { .. }
        | Inst::SimdExtract { .. }
        | Inst::PutLanes { .. }
        | Inst::DescriptorRef { .. }
        | Inst::Const { .. }
        | Inst::ReadStatic { .. }
        | Inst::FunctionRef { .. }
        | Inst::Unary { .. }
        | Inst::Binary { .. }
        | Inst::Compare { .. }
        | Inst::Convert { .. }
        | Inst::IntArith { .. }
        | Inst::MulAdd { .. }
        | Inst::ScalarUnary { .. }
        | Inst::Address { .. }
        | Inst::Read { .. }
        | Inst::Store { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. }
        | Inst::UpdateMask { .. }
        | Inst::Pointer { .. }
        | Inst::Free { .. }
        | Inst::FrameAdmit { .. }
        | Inst::FrameActive { .. }
        | Inst::FrameRefund { .. }
        | Inst::Copy { .. }
        | Inst::Grow { .. }
        | Inst::Case { .. }
        | Inst::SetCase { .. }
        | Inst::RegionOpen { .. }
        | Inst::RegionClose { .. }
        | Inst::Trim { .. }
        | Inst::LimitEnter { .. }
        | Inst::LimitExit
        | Inst::Drop { .. }
        | Inst::Share { .. }
        | Inst::Release { .. }
        | Inst::TryUnwrap { .. }
        | Inst::SeqPush { .. }
        | Inst::SeqPop { .. }
        | Inst::SeqTruncate { .. }
        | Inst::Exchange { .. }
        | Inst::Step { .. }
        | Inst::PromoteFrame { .. }
        | Inst::LayoutConst { .. }
        | Inst::CompactWidth { .. }
        | Inst::BuiltinUse { .. }
        | Inst::LoopIteration
        | Inst::Move { .. }
        | Inst::Prefetch { .. }
        | Inst::Closure { .. }
        | Inst::Carrier { .. }
        | Inst::StackCheck { .. } => Ok(()),
    }
}

pub fn terminator(term: &Terminator) {
    match term {
        Terminator::Jump(_)
        | Terminator::Branch { .. }
        | Terminator::Switch { .. }
        | Terminator::Return(_)
        | Terminator::Unreachable
        | Terminator::Raise { .. }
        | Terminator::Propagate => {}
    }
}
