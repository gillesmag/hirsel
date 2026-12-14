use super::{
    HostOp, Loan, Module, Param, PlaceTy, Pointee, Result_, Scalar, SigId, Signature, TokenKind,
    Ty, TypeId, Vector,
};
use hirsel_core_layout::{Body as ShapeBody, FieldTy, Handle, Repr, TypeRef};
mod binding;
mod carriers;
mod check;
mod descriptor;
mod fails;
mod remap;
mod rows;
mod wait;
mod writer_callback;
use rows::{
    is_byte_carrier_row, is_cause_row, is_flow_record, is_static_strings_row, latest_arc_target,
    plain_place_size,
};
pub(crate) use rows::{is_plain_field, is_plain_place, is_plain_row};
pub use wait::Wait;
pub use writer_callback::{WriterBuild, WriterCallback, writer_build, writer_callback};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtPtr {
    WriterSequence(TypeId),
    WriterParent(TypeId),
    WriterText,
    WriterLeaf(Scalar),
    WriterOfSequence(TypeId),
    WriterCompact(TypeId),
    WriterPlainValue(TypeId),
    Place(PlaceTy),
    SharedNode(TypeId),
    LatestArcNode(TypeId),
    ResourceNode(TypeId),
    Token(TokenKind),
    ConnHandle,
    SpawnFn {
        x: TypeId,
        r: TypeId,
        with_env: bool,
    },
    StaticBytes,
    ByteStorage,
    PlainReadBytes,
    PlainMut(u64),
    ZeroBytesStorage,
    ZeroBytesElement,
    ByteCarrier,
    CarrierOfPlain,
    CarrierOfByteCarriers,
    CarrierOfSecrets,
    CarrierOfSockets,
    ExecRuleArgument,
    FlowRecord,
    CauseRow,
    StaticStringsRow,
    PackDescriptor,
    PackHandle,
    PackSlot,
    PackEntry,
    OutPackHandle,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtTy {
    Scalar(Scalar),
    Vector(Vector),
    Ptr(RtPtr),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtParam {
    Value(RtTy),
    Address { place: PlaceTy, loan: Loan },
    Own(RtPtr),
    Borrow { ptr: RtPtr, loan: Loan },
}

impl RtParam {
    pub const fn word(t: RtTy) -> Self {
        match t {
            RtTy::Ptr(ptr) => Self::Borrow {
                ptr,
                loan: match ptr {
                    RtPtr::PlainMut(_)
                    | RtPtr::Place(_)
                    | RtPtr::ZeroBytesStorage
                    | RtPtr::OutPackHandle => Loan::Mut,
                    _ => Loan::View,
                },
            },
            t => Self::Value(t),
        }
    }
    const fn out(t: RtTy) -> Self {
        match t {
            RtTy::Ptr(ptr) => Self::Borrow {
                ptr,
                loan: Loan::Mut,
            },
            _ => panic!("a written operand is a pointer"),
        }
    }
    const fn own(t: RtTy) -> Self {
        match t {
            RtTy::Ptr(ptr) => Self::Own(ptr),
            _ => panic!("an owned operand is a pointer"),
        }
    }
    pub const fn value(self) -> Option<RtTy> {
        match self {
            Self::Value(t) => Some(t),
            Self::Own(ptr) | Self::Borrow { ptr, .. } => Some(RtTy::Ptr(ptr)),
            Self::Address { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct RtSig {
    pub params: Vec<RtParam>,
    pub results: Vec<RtTy>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtOp {
    Spawn {
        x: TypeId,
        r: TypeId,
    },
    Join {
        r: TypeId,
    },
    TryJoin {
        r: TypeId,
    },
    Cancel,
    Widen,
    GiveBack,
    CheckCancel,
    ChannelNew {
        item: TypeId,
    },
    ChannelSender,
    ChannelDepth,
    Send {
        item: TypeId,
    },
    TrySend {
        item: TypeId,
    },
    Receive {
        item: TypeId,
    },
    ReceiveUntil {
        item: TypeId,
    },
    TryReceive {
        item: TypeId,
    },
    LatestNew {
        item: TypeId,
    },
    LatestHandle,
    ConnNew {
        item: TypeId,
    },
    ConnClient,
    SecretShare,
    ConnSend {
        item: TypeId,
    },
    ConnTrySend {
        item: TypeId,
    },
    ConnReceive {
        item: TypeId,
    },
    ConnTryReceive {
        item: TypeId,
    },
    ConnReceiveUntil {
        item: TypeId,
    },
    SpawnUnit {
        x: TypeId,
        r: TypeId,
    },
    SpawnUnitOn {
        x: TypeId,
        r: TypeId,
    },
    CoresAvailable,
    CoresSplit,
    LatestPublish {
        item: TypeId,
    },
    LatestRead {
        item: TypeId,
    },
    PostedNew {
        item: TypeId,
    },
    PostedReader,
    PostedPublish {
        item: TypeId,
    },
    PostedRead {
        item: TypeId,
    },
    PostedReadIfNewer {
        item: TypeId,
    },
    SharedNew {
        item: TypeId,
    },
    SharedShare {
        item: TypeId,
    },
    SharedRelease {
        item: TypeId,
    },
    DestId,
    CompareBytes,
    MapHashBytes,
    MapHashWord,
    MapHashStart,
    MapHashAddWord,
    MapHashAddBytes,
    MapHashFinish,
    MapPlaceWord,
    MapPlaceBytes,
    MapStrongWord,
    MapStrongBytes,
    MapStrongStart,
    Sha256Blocks,
    Sha512Blocks,
    CauseNext,
    CauseValue,
    ArgsLen,
    ArgsGet,
    Host(HostOp),
    IsolateEnter,
    IsolateLeave,
    IsolateCatch,
    StepEnter,
    StepLeave,
    StepCatch,
    WorkSteps,
    ByteGrant {
        current: bool,
    },
    LaunchWord,
    LaunchTarget {
        view: TypeId,
    },
    ServingFields {
        view: TypeId,
    },
    PrepareFields {
        view: TypeId,
    },
    ClassInstallFields {
        view: TypeId,
    },
    ClassInstallReply,
    DescribeEmit,
    Flow(hirsel_core_layout::flow::Op),
    Sha1Blocks,
    ZeroBytes,
    Xxh3Short,
    Xxh3Stripes,
    Xxh3Blocks,
    LifecycleSession,
    StartupScratch,
    FrontSession,
    IngressRight,
    SeatRight,
    InstalledBindings {
        output: TypeId,
    },
    AdoptBindings {
        output: TypeId,
    },
    ReleaseBindings,
    RunnerCompute {
        output: TypeId,
        input: TypeId,
    },
    RunnerGranted {
        output: TypeId,
        input: TypeId,
    },
    RunnerTransactLocal {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerTransactServe {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerTransactResume {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerTransactTrigger {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerTransactAttempt {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerQuery {
        output: TypeId,
        declarations: TypeId,
        input: TypeId,
    },
    RunnerFencedAttempt {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },

    Crc32,
    Crc32c,
    Crc64Nvme,
    TelemetryEmit,
    TelemetryOpen,
    TelemetryClose,
    TelemetryAdd,
    TelemetryDrain,
    TelemetryCell,
    Mldsa65Verify,
    Argon2id,
    FrameRecord(TypeId),
    Returnable(Wait),
    ReceiveRec {
        item: TypeId,
    },
    Transfer {
        x: TypeId,
        r: TypeId,
    },
    Sha1Compress,
    GlueMark,
    GluePush {
        frame: TypeId,
    },
    GluePop {
        frame: TypeId,
    },
    GlueCut,
    Closed(u8),
    CodeBind,
    CodeLoad,
    CodeShare,
    CodeSlotNew,
    CodeActivate,
    CodeDispatchBegin,
    CodeDispatchEnd,
    HeldNew {
        item: TypeId,
    },
    HeldTake {
        item: TypeId,
    },
    ResourceOrigin {
        item: TypeId,
    },
    StaticString,
    StaticFrozen,
    ByteCapacity {
        carrier: TypeId,
    },
    DropStaticStrings,
    ShareStaticFrozen,
    ReleaseStaticBytes,
    DataDecode {
        witness: TypeId,
        bytes: TypeId,
        output: TypeId,
    },
    CodeIdentity,
    CodeRevision,
    StepRoom,
    StepPaid,
    StepRemaining,
    StepEnterClamped,
    CtBarrier,
    ProfMark,
    ProfLink,
    ProfUnitState,
    ProfCount,
    TryAesRound,
    TryClmul,
    FailCauses,
    GuestExit,
    GuestTrap,
    WriterLast {
        output: TypeId,
    },
    WriterCompleted {
        output: TypeId,
    },
    WriterPush {
        input: TypeId,
    },
    WriterPlain {
        input: TypeId,
        output: TypeId,
        last: bool,
    },
    WriterScalar,
    WriterCloseText,
    WriterEmitLeaf(Scalar),
    WriterAppend {
        callback: TypeId,
    },
    WriterCloseSequence {
        row: TypeId,
    },
    BuildStream {
        callback: TypeId,
        output: TypeId,
    },
    FinishBuilder {
        input: TypeId,
        output: TypeId,
        trim: bool,
    },
    LocatorElement {
        input: TypeId,
        output: TypeId,
    },
    LocatorField {
        input: TypeId,
        output: TypeId,
        case: u32,
        field: u32,
    },
    SequenceOffsets {
        input: TypeId,
        output: TypeId,
    },
    CloneLocator {
        row: TypeId,
    },
    TextCopyIn {
        input: TypeId,
        output: TypeId,
    },
    SealBuilder {
        input: TypeId,
        output: TypeId,
    },
    FreezeSpan {
        input: TypeId,
        output: TypeId,
    },
    LocatorStep {
        input: TypeId,
        output: TypeId,
    },
    SeqIndexElement {
        input: TypeId,
        output: TypeId,
    },
    WriterEmitPlain {
        input: TypeId,
    },
    WriterCase {
        row: TypeId,
        case: u32,
    },
    WriterField {
        row: TypeId,
        case: u32,
        field: u32,
        callback: TypeId,
    },
    WriterFieldScalar {
        row: TypeId,
        case: u32,
        field: u32,
        scalar: Scalar,
    },
    WriterFieldValue {
        row: TypeId,
        case: u32,
        field: u32,
        input: TypeId,
    },
    WriterFinishRecord {
        row: TypeId,
        case: u32,
    },
}
