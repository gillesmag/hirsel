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

/// One pointer predicate in a closed [`RtSig`] descriptor (COREIR-POINTER-PROVENANCE §3.10).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtPtr {
    /// Sequence writer whose element is the locator payload of this Option row.
    WriterSequence(TypeId),
    WriterParent(TypeId),
    WriterText,
    WriterLeaf(Scalar),
    WriterOfSequence(TypeId),
    WriterCompact(TypeId),
    WriterPlainValue(TypeId),
    /// Exact `Pointee::Place(place)`.
    Place(PlaceTy),
    /// Exact `Pointee::Node(FieldTy::Shared(item))`.
    SharedNode(TypeId),
    /// Exact `Pointee::Node(FieldTy::Arc(t))` where `item` is `Arc[T]`.
    LatestArcNode(TypeId),
    /// Exact `Pointee::Node(FieldTy::Inline(item))`.
    ResourceNode(TypeId),
    /// Exact `Pointee::Token(kind)`.
    Token(TokenKind),
    /// `Pointee::Token(TokenKind::Handle(Handle::Client | Handle::Inbox))`.
    ConnHandle,
    /// `Pointee::Function(g)` matching the task entry signature for `(x, r)`.
    SpawnFn {
        x: TypeId,
        r: TypeId,
        with_env: bool,
    },
    /// `Pointee::Static(_)`.
    StaticBytes,
    /// `Pointee::Storage(FieldTy::Seq(Scalar::U8))`.
    ByteStorage,
    /// `Pointee::Storage(FieldTy::Seq(Scalar::U8))` or `Pointee::Static(_)` or
    /// `Pointee::Place(p)` where `p` is plain (read-only byte buffer).
    PlainReadBytes,
    /// `Pointee::Place(p)` where `p` is plain and at least `min_bytes` bytes (or any plain
    /// declared/scalar place when `min_bytes == 0`).
    PlainMut(u64),
    /// `Pointee::Storage(FieldTy::Seq(Scalar(s)))` for plain integer scalar `s`, unified
    /// with [`Self::ZeroBytesElement`].
    ZeroBytesStorage,
    /// `Pointee::Place(PlaceTy::Value(Ty::Scalar(s)))` matching [`Self::ZeroBytesStorage`].
    ZeroBytesElement,
    /// `Pointee::Place(PlaceTy::Declared(t))` where `t` is a byte carrier (`Seq(U8)`).
    ByteCarrier,
    /// `Pointee::Place(PlaceTy::Declared(t))` where `t` is a `Seq(elem)` of plain elements.
    CarrierOfPlain,
    /// `Pointee::Place(PlaceTy::Declared(t))` where `t` is a `Seq` of byte carriers or pairs of byte carriers.
    CarrierOfByteCarriers,
    /// `Pointee::Place(PlaceTy::Declared(t))` where `t` is a `Seq` of `Handle::Secret` or records of `Handle::Secret` + plain scalars.
    CarrierOfSecrets,
    /// `Pointee::Place(PlaceTy::Declared(t))` where `t` is a `Seq` of `Handle::Socket`.
    CarrierOfSockets,
    /// `Pointee::Place(PlaceTy::Declared(t))` where `t` is a byte carrier, or a `Seq` of
    /// variant rows whose cases hold nothing or one byte carrier (`exec.narrow`'s `Form`).
    ExecRuleArgument,
    /// `Pointee::Place(PlaceTy::Declared(t))` where `t` is a flat `Repr::Scoped` record of scalars, `Handle::Flow`, and `FieldTy::Ptr`.
    FlowRecord,
    /// `Pointee::Place(PlaceTy::Declared(t))` for a `Cause` row.
    CauseRow,
    /// `Pointee::Place(PlaceTy::Declared(t))` for contiguous static `String` leaves.
    StaticStringsRow,
    /// `Pointee::Descriptor(g)` unified on `g` within the call.
    PackDescriptor,
    /// `Pointee::Pack(g)` unified on `g` within the call.
    PackHandle,
    /// `Pointee::PackSlot(g)` unified on `g` within the call.
    PackSlot,
    /// `Pointee::PackEntry(g)` unified on `g` within the call.
    PackEntry,
    /// `Pointee::Place(PlaceTy::Value(Ty::Ptr(pt)))` where `pt` is `Pointee::Pack(g)` unified on `g`.
    OutPackHandle,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtTy {
    Scalar(Scalar),
    Vector(Vector),
    Ptr(RtPtr),
}

/// A runtime operation's operand, stated as a [`Param`] is: a pointer operand says
/// whether the operation takes its ownership or borrows it for the call.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtParam {
    /// A scalar or vector word; never a pointer.
    Value(RtTy),
    Address {
        place: PlaceTy,
        loan: Loan,
    },
    Own(RtPtr),
    Borrow {
        ptr: RtPtr,
        loan: Loan,
    },
}

impl RtParam {
    /// A word operand: a scalar or vector by value, or a pointer borrowed for the
    /// call, `mut` for an output place and `view` otherwise.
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
    /// A pointer operand the operation writes through.
    const fn out(t: RtTy) -> Self {
        match t {
            RtTy::Ptr(ptr) => Self::Borrow {
                ptr,
                loan: Loan::Mut,
            },
            _ => panic!("a written operand is a pointer"),
        }
    }
    /// A pointer operand whose ownership the operation takes.
    const fn own(t: RtTy) -> Self {
        match t {
            RtTy::Ptr(ptr) => Self::Own(ptr),
            _ => panic!("an owned operand is a pointer"),
        }
    }
    /// The word an argument for this operand passes, or `None` for an address.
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

/// Engine operations a call can name. Rows are in the crate docs;
/// a `take` argument is passed by address and is the callee's only after the
/// operation's commit point (FAIL-3), so a refused operation leaves it in place.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtOp {
    Spawn {
        x: TypeId,
        r: TypeId,
    },
    Join {
        r: TypeId,
    },
    /// `task.try_join`: `Join`'s row that never waits; kind 3 is a running
    /// child, whose handle stays with the caller.
    TryJoin {
        r: TypeId,
    },
    Cancel,
    /// `task.widen` (MEM-19): the holder pays and the child's limit grows.
    Widen,
    /// `task.give_back` (MEM-19): the running task's limit shrinks, its funder gains.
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
    /// `latest.new`: `item` is `Arc[T]`, whose drop the root keeps for its last handle.
    LatestNew {
        item: TypeId,
    },
    LatestHandle,
    /// `conn.new` (CONC-17): `(cap, b) -> (client, inbox, available)`; a null
    /// client is `Capacity`, and `cap` 0 fails with `Bounds`.
    ConnNew {
        item: TypeId,
    },
    /// `conn.client`: one more client of the same connection.
    ConnClient,
    /// `secret.share` (TLS-5): one more holder of the designation, as its key.
    SecretShare,
    /// `conn.send`: 0 accepted, 1 closed (the item stays in its place).
    ConnSend {
        item: TypeId,
    },
    /// `conn.try_send`: 0 accepted, 1 closed, 2 full (the item stays in its place).
    ConnTrySend {
        item: TypeId,
    },
    /// `conn.receive`: `(outcome, requested, available)`, outcome 0 an item,
    /// 1 closed, 2 `Capacity` (the item stays queued).
    ConnReceive {
        item: TypeId,
    },
    /// `conn.try_receive`: as `ConnReceive`, and outcome 3 empty.
    ConnTryReceive {
        item: TypeId,
    },
    /// `conn.receive_until`: as `ConnTryReceive`, with an optional deadline.
    ConnReceiveUntil {
        item: TypeId,
    },
    /// `task.spawn_unit` (CONC-15): `Spawn`'s operands, and
    /// `(task, requested, available)`; a null task is `Capacity`.
    SpawnUnit {
        x: TypeId,
        r: TypeId,
    },
    /// `task.spawn_unit_on` (CONC-15): `SpawnUnit`'s operands plus a `Cores`
    /// handle; `(task, requested, available)`; a null task is `Capacity`.
    SpawnUnitOn {
        x: TypeId,
        r: TypeId,
    },
    /// `cores.available` (CAP-4, CONC-15): pure single-Unit read of unlent cores.
    CoresAvailable,
    /// `cores.split` (CAP-7, MEM-24): `(cores, n) -> (child, requested, available)`;
    /// a null child is `Capacity`.
    CoresSplit,
    /// Installs a node and returns the old root's node, which the caller releases.
    LatestPublish {
        item: TypeId,
    },
    /// The root's node, which the caller shares before any other event.
    LatestRead {
        item: TypeId,
    },
    /// `posted.new` (CONC-15): `(first_shared_node) -> (publisher, reader, available)`;
    /// admits `POSTED_ROOT` (64 B) and takes `first` only on success; null publisher is `Capacity`.
    PostedNew {
        item: TypeId,
    },
    /// `posted.reader` (CONC-15): one more reader handle to the same root.
    PostedReader,
    /// `posted.publish` (CONC-15): installs a `Shared[T]` node and returns the new version (`u64`).
    PostedPublish {
        item: TypeId,
    },
    /// `posted.read` (CONC-15): returns `(version, shared_node)` for the current snapshot.
    PostedRead {
        item: TypeId,
    },
    /// `posted.read_if_newer` (CONC-15): returns `(version, shared_node)`, or `(0, null)` when `current <= since`.
    PostedReadIfNewer {
        item: TypeId,
    },
    /// `shared.new` (CONC-15): `(x, charge) -> (node, available)`; the runtime
    /// admits `charge` and moves `x` into a new node. A null node is `Capacity`,
    /// with `x` still in its place.
    SharedNew {
        item: TypeId,
    },
    /// `shared.share`: one more holder of the node, counted atomically and not
    /// an event (CONC-15).
    SharedShare {
        item: TypeId,
    },
    /// One holder of a `Shared[item]` node fewer; the last one cleans the payload
    /// and refunds the node through its own record (CONC-15).
    SharedRelease {
        item: TypeId,
    },
    DestId,
    /// Bytewise order of two byte ranges (SEM-7): `String`, `Text` and `Bytes`.
    CompareBytes,
    /// Keyed SipHash-1-3 over a byte sequence or one canonical scalar word.
    MapHashBytes,
    MapHashWord,
    /// Composite Hash: initialize, append to, and finish the caller's scratch.
    MapHashStart,
    MapHashAddWord,
    MapHashAddBytes,
    MapHashFinish,
    MapPlaceWord,
    MapPlaceBytes,
    MapStrongWord,
    MapStrongBytes,
    MapStrongStart,
    /// The SHA-256 compression of whole blocks into an eight-word state (crate docs, "SHA-256").
    Sha256Blocks,
    Sha512Blocks,
    /// The next cell of a `Causes` chain, or null (crate docs, "Causes").
    CauseNext,
    /// A cause cell's `Cause`, in core's layout (crate docs, "Causes").
    CauseValue,
    /// `args.len` (CAP-5): the run's argument count.
    ArgsLen,
    /// `args.get`: a run-owned `String` carrier of capacity 0, or null.
    ArgsGet,
    /// A provider operation of `host`, `stdout` or `stderr` (CAP-5).
    Host(HostOp),
    /// `isolate`'s entry: reserve a cause cell (crate docs, "Isolation").
    IsolateEnter,
    /// `isolate`'s body returned: refund the innermost reservation.
    IsolateLeave,
    /// `isolate`'s handler: take the caught chain as a `Causes`, or fail on with
    /// it when its primary cause is `Cancelled`.
    IsolateCatch,
    /// Reserve steps from the current bound; false leaves the stack unchanged.
    StepEnter,
    /// Close the current lexical step scope and refund unused steps.
    StepLeave,
    /// Close a failed step scope, catching only its own OutOfTime causes.
    StepCatch,
    /// Charge MEM-30's logical units. The low six bits of the second operand
    /// name the quantum's exponent. The third operand is the fixed weight.
    WorkSteps,
    /// Read (kind, limit) from the calling task's original or active byte grant.
    ByteGrant {
        current: bool,
    },
    /// Private immutable launch metadata: `(field, index) -> word`.
    LaunchWord,
    /// Private launch target as a borrowed String carrier, anchored to this run.
    LaunchTarget {
        view: TypeId,
    },
    /// The fixed Runner serving fields, borrowed from the active Execution.
    ServingFields {
        view: TypeId,
    },
    /// Borrow the immutable one-shot Prepare input.
    PrepareFields {
        view: TypeId,
    },
    /// Borrow the class Install input pinned by this Execution.
    ClassInstallFields {
        view: TypeId,
    },
    /// Deliver Runner's bounded class Install answer to this Execution.
    ClassInstallReply,
    /// Write a Bytes carrier through the private describe transport.
    DescribeEmit,
    /// Owner flow operation with pointers to its fixed operand and result words.
    Flow(hirsel_core_layout::flow::Op),
    /// SHA-1 compression of a byte span and its RFC 3174 padding.
    Sha1Blocks,
    /// Zero a byte span of a list's storage (crate docs, "Zero fill").
    ZeroBytes,
    /// XXH3-64 kernels: short (<= 240 B), stripes (64 B), and blocks (1024 B).
    Xxh3Short,
    Xxh3Stripes,
    Xxh3Blocks,
    /// Take the lifecycle control stream designated by the Place host.
    LifecycleSession,
    /// Take the scoped export and backup directory from this Place's startup.
    StartupScratch,
    /// Take this Place's connected Front stream once.
    FrontSession,
    /// Take one right the launcher gave this process, selected by the second operand.
    /// 0 to 3 are the supervised ingress Execution's: its control session, or the
    /// listener, Place stream or edge stream of the named transfer. 4 and 5 read secret
    /// right `index` (launch.md "Secret rights"): a new holder of its `Secret`, or its
    /// label.
    IngressRight,
    SeatRight,
    InstalledBindings {
        output: TypeId,
    },
    /// Adopt the registered table of a Place this Program starts (PACK-17):
    /// `(out handle, table address, fact descriptor)`.
    AdoptBindings {
        output: TypeId,
    },
    /// Forget an adopted table's handle.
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

    /// Extend a finalized IEEE CRC-32, Castagnoli CRC-32C, or NVME CRC-64 over a byte range.
    Crc32,
    Crc32c,
    Crc64Nvme,
    /// Append one telemetry record to the executing unit's ring (TEL-1).
    TelemetryEmit,
    /// Stamp the start of a span in the executing unit's open-span table.
    TelemetryOpen,
    /// Finish a span: one record with both stamps, and its latency sample.
    TelemetryClose,
    /// Add to one of the executing unit's telemetry counters.
    TelemetryAdd,
    /// Move whole records out of one sink's ring.
    TelemetryDrain,
    /// Read one word of a sink's cells.
    TelemetryCell,
    /// Verify an ML-DSA-65 (FIPS 204) signature over a message with an empty context.
    Mldsa65Verify,
    /// Argon2id v0x13 with block steps and temporary working-memory admission.
    Argon2id,
    /// The running task's frame record (`crate::returnable`): a place of the root's frame row, given
    /// its size. Allocated on first entry, reused on resume, and freed when the root ends.
    FrameRecord(TypeId),
    /// A wait that may park with the stack given back (`crate::returnable`):
    /// a leading pointer to the caller's child word, then the wrapped row's
    /// operands and results. The word is 1 when the task parked and the
    /// result is not yet delivered, else 0 with the row's result.
    Returnable(Wait),
    /// `Receive` that may park with the stack given back (`crate::returnable`):
    /// a leading pointer to the caller's child word, then `Receive`'s operands.
    /// The word is 1 when the task parked and nothing is received yet, else 0
    /// with `Receive`'s outcome.
    ReceiveRec {
        item: TypeId,
    },
    /// Hand the running task to a fresh root (`crate::returnable`): copy the
    /// `x` input the leading address takes into new zero-charge task input,
    /// with the code word after it, and make the task's body enter that code
    /// through the transfer glue of `(x, r)` once its current frames have
    /// returned; a nonzero `u8` says the root reads none of it once parked,
    /// so it is freed then. True when taken; false (no frame record, replay).
    Transfer {
        x: TypeId,
        r: TypeId,
    },
    /// SHA-1 compression of complete blocks, without padding.
    Sha1Compress,
    /// FAIL-17 glue worklist (crate docs, "Glue worklist"): the running task's
    /// worklist depth, the mark a walk truncates back to.
    GlueMark,
    /// Push one typed `Repr::Scoped` continuation frame (`<= 32` bytes) on the worklist,
    /// tagged with `abi_closure(frame).hash` (COREIR-POINTER-PROVENANCE item 30).
    GluePush {
        frame: TypeId,
    },
    /// Pop the top entry above the mark operand into `out`, checking its recorded hash
    /// against `abi_closure(frame).hash` (run stop `Code` on mismatch).
    GluePop {
        frame: TypeId,
    },
    /// Truncate the worklist to the mark operand.
    GlueCut,
    /// A function on LANG-20's closed list is reached; [`super::CLOSED`] names it by
    /// index. It does nothing at run time. A constant's initialiser that
    /// reaches it stops there, and the constant is refused.
    Closed(u8),
    /// `code.bind(f)`: bind a PROG-9 descriptor to a `Code[F]` handle (PACK-14).
    CodeBind,
    /// `code.load[F](loader, key, entry_id)`: validate and load a typed entry (PACK-14).
    CodeLoad,
    /// `code.share(c)`: retain one more counted `Code[F]` handle (PACK-14).
    CodeShare,
    /// `code.slot[F](loader)`: create an empty version-0 `CodeSlot[F]` (PACK-14).
    CodeSlotNew,
    /// `code.activate(mut s, expected, c)`: linearised slot swap (PACK-14).
    CodeActivate,
    /// `code.dispatch` entry: borrow worker-cached generation, or null if empty (PACK-14).
    CodeDispatchBegin,
    /// `code.dispatch` exit: release worker borrow or promoted continuation pin (PACK-14).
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
    /// Relocate a loaded image's owned static `String` literal into its `CauseData` R/NX mapping.
    StaticString,
    /// The metadata of a static `FrozenBytes` over `(data, len)`: the static tag,
    /// or a loaded image's literal relocated into its `CauseData` R/NX mapping.
    StaticFrozen,
    /// Read the writable capacity word of the `carrier` row. A loaded String
    /// literal's tagged owner reads as no capacity. A generic carrier is
    /// decided by its instance.
    ByteCapacity {
        carrier: TypeId,
    },
    /// Drop the contiguous String leaves of an immutable literal binding.
    DropStaticStrings,
    /// Try to share a FrozenBytes literal, retaining its native owner.
    ShareStaticFrozen,
    /// Release the count encoded in a loaded String capacity.
    ReleaseStaticBytes,
    /// Borrow the compiler witness and input. The next nine words are the
    /// data limits in declaration order. Commit the owned result only on the
    /// normal edge. On a capacity or step failure the operation frees every
    /// staged block and the destination remains uninitialized.
    DataDecode {
        witness: TypeId,
        bytes: TypeId,
        output: TypeId,
    },
    /// `code.identity(c)`: PROG-9 identity bytes view anchored in `c` (PACK-14).
    CodeIdentity,
    /// `code.revision(c)`: optional PROG-9 revision bytes view anchored in `c` (PACK-14).
    CodeRevision,
    /// Specialization only. True when enough steps remain before the next slice end, draw or refusal.
    StepRoom,
    /// Specialization only. Spend the count unchecked under a `StepRoom` grant.
    StepPaid,
    /// Fuel available in the active account, or u64::MAX when unbounded.
    StepRemaining,
    /// Reserve up to the requested steps, returning the reservation.
    StepEnterClamped,
    CtBarrier,
    TryAesRound,
    TryClmul,
    /// Transfer the owned chain to the current failure and enter cleanup.
    FailCauses,
    /// `foreign.guest_exit(m, code)` (FFI-12): stop the contained invocation
    /// whose import is running with `exit code`, and enter cleanup.
    GuestExit,
    /// `foreign.guest_trap(m)` (FFI-12): stop the contained invocation whose
    /// import is running with `unreachable`, and enter cleanup.
    GuestTrap,
    /// Publish the last receipted element of a sequence writer, if any.
    WriterLast {
        output: TypeId,
    },
    /// Publish one receipted element by its zero-based index.
    WriterCompleted {
        output: TypeId,
    },
    /// Append UTF-8 to the current Text frame. The private root records a
    /// failed reservation even when the caller ignores the Overflow result.
    WriterPush {
        input: TypeId,
    },
    /// Read the packed bytes of one completed plain element into a bounded
    /// read-only carrier. An absent element has an empty carrier.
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
    /// Seal the active sequence and its index trailer, if present.
    WriterCloseSequence {
        row: TypeId,
    },
    /// Locate the selected field in the active compact case at the parent's width.
    /// Consume the sealed builder and return its frozen used window. Trim refunds
    /// the original region entry before the handle goes out of scope.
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
    /// Build or copy the SeqIndex offset table in the destination region.
    SequenceOffsets {
        input: TypeId,
        output: TypeId,
    },
    CloneLocator {
        row: TypeId,
    },
    /// Copy the bytes of a string into a fresh region-held Text. The region
    /// supplies the only result origin. No mutable descriptor leaves the call.
    TextCopyIn {
        input: TypeId,
        output: TypeId,
    },
    /// Consume a region buffer from `build_in` into a sealed builder descriptor.
    SealBuilder {
        input: TypeId,
        output: TypeId,
    },
    /// Consume a non-empty `SpanBuilder` region buffer into a frozen `FixedSpan` locator.
    FreezeSpan {
        input: TypeId,
        output: TypeId,
    },
    /// Advance a single-cursor sequence iteration by one locator element.
    LocatorStep {
        input: TypeId,
        output: TypeId,
    },
    /// Look up one locator element from a `SeqIndex` using its precomputed offset table.
    SeqIndexElement {
        input: TypeId,
        output: TypeId,
    },
    /// Consume a non-scalar plain or `FixedSpan` writer in one checked reservation.
    WriterEmitPlain {
        input: TypeId,
    },
    /// Select the active case of a compact variant writer once before its fields.
    WriterCase {
        row: TypeId,
        case: u32,
    },
    /// Delegate one field of a compact record or variant writer to a child callback.
    WriterField {
        row: TypeId,
        case: u32,
        field: u32,
        callback: TypeId,
    },
    /// Write one scalar field of a compact record or variant writer in declaration order.
    WriterFieldScalar {
        row: TypeId,
        case: u32,
        field: u32,
        scalar: Scalar,
    },
    /// Write one plain, `Text`, or `FixedSpan` field of a compact record or variant writer.
    WriterFieldValue {
        row: TypeId,
        case: u32,
        field: u32,
        input: TypeId,
    },
    /// Finish a compact record or variant writer once every field of the chosen case is complete.
    WriterFinishRecord {
        row: TypeId,
        case: u32,
    },
}
