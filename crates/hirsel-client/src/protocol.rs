//! The client contract's types. `hirsel sdk rust-protocol` writes this file.

pub const CLIENT_CONTRACT_DIGEST: Option<&str> =
    Some("f550085e11e2c34d695c2a3e946ded3a17b534f6bd60e52b5f794c280ec47a9f");
pub const SUBPROTOCOL: &str = "hirsel.16";

crate::wire! {
    type RowKeyTable = u32;
}

crate::wire! {
    enum Frame {
        0 => Hello(f0: Vec<Want>, f1: WindowWant, f2: Option<StorePosition>),
        1 => Call(f0: Vec<CallStart>, f1: Vec<SettledCursor>),
        2 => Subscribe(f0: u32, f1: u32, f2: Vec<u8>, f3: Option<Vec<u8>>, f4: Option<Freshness>, f5: Option<Context>),
        3 => Unsubscribe(f0: u32),
        4 => Welcome(f0: Caller, f1: u64, f2: CallCredit, f3: u32, f4: u64, f5: Vec<u8>, f6: String, f7: u64, f8: u64, f9: u64, f10: StoreId, f11: u32, f12: QueueLimits),
        5 => Placed(f0: Entry),
        6 => Batch(f0: u64, f1: Server, f2: u64, f3: Vec<Group>, f4: Vec<Done>, f5: Vec<LocalDone>, f6: Vec<QueueReply>, f7: Option<CallCredit>, f8: Option<Round>),
        7 => Ended(f0: u32, f1: Outcome),
        8 => Reset(f0: u64, f1: Server, f2: u64, f3: Vec<Done>, f4: Vec<LocalDone>, f5: Vec<QueueReply>),
        9 => Set(f0: u32, f1: Option<Vec<u8>>),
        10 => Send(f0: u32, f1: Option<u32>, f2: Vec<u8>),
        11 => Live(f0: Vec<Part>),
        12 => Window(f0: u64, f1: WindowWant, f2: u64, f3: u64, f4: Vec<SettledCursor>),
        13 => Credit(f0: u64, f1: CallCredit),
        14 => WindowRefused(f0: u64, f1: u32, f2: u32),
        15 => SubjectTooLong(f0: u64, f1: u64),
        16 => SendCredit(f0: u64),
        17 => Ping(f0: u64),
        18 => Pong(f0: u64),
        19 => Latest(f0: StreamId),
        20 => LatestPosition(f0: StreamId, f1: Option<(u64, Vec<u8>,)>),
        21 => RefusedOpen(f0: Refusal),
        22 => QueueResume(f0: ResumeQueue),
        23 => QueueReady(f0: StreamId, f1: u64, f2: QueuePlacementStatus),
        24 => CallPiece(f0: u64, f1: u32, f2: Vec<u8>),
        25 => Revoked(f0: u64),
    }
}

crate::wire! {
    struct Want {
        identity: Vec<u8>,
        args_fp: u64,
        result_fp: u64,
        recovery: Option<Recovery>,
    }
}

crate::wire! {
    enum Recovery {
        0 => Recovered,
        1 => Unrecovered,
        2 => Participating,
    }
}

crate::wire! {
    struct WindowWant {
        calls: u32,
        byte_count: u64,
        head_bytes: u32,
    }
}

crate::wire! {
    struct StorePosition {
        store: StoreId,
        branch: u32,
        version: u64,
    }
}

crate::wire! {
    struct StoreId {
        hi: u64,
        lo: u64,
    }
}

crate::wire! {
    enum CallStart {
        0 => StreamStart(f0: u32, f1: CallItem),
        1 => LocalStart(f0: u32, f1: LocalItem),
        2 => NumberedStart(f0: u32, f1: QueueCallItem),
        3 => OnceStart(f0: u32, f1: QueueCallItem),
    }
}

crate::wire! {
    struct CallItem {
        stream: StreamId,
        p: u64,
        slot: u32,
        deadline_ms: u32,
        arg: Vec<u8>,
        trace: Option<Context>,
    }
}

crate::wire! {
    struct StreamId {
        t: u64,
        n: u64,
    }
}

crate::wire! {
    struct ProtocolTuple0 {
        item0: u8,
        item1: u8,
        item2: u8,
        item3: u8,
        item4: u8,
        item5: u8,
        item6: u8,
        item7: u8,
        item8: u8,
        item9: u8,
        item10: u8,
        item11: u8,
        item12: u8,
        item13: u8,
        item14: u8,
        item15: u8,
        item16: u8,
        item17: u8,
        item18: u8,
        item19: u8,
        item20: u8,
        item21: u8,
        item22: u8,
        item23: u8,
        item24: u8,
    }
}

crate::wire! {
    type Context = ProtocolTuple0;
}

crate::wire! {
    struct LocalItem {
        id: u64,
        slot: u32,
        deadline_ms: u32,
        arg: Vec<u8>,
        trace: Option<Context>,
    }
}

crate::wire! {
    struct QueueCallItem {
        handle: u64,
        epoch: u64,
        key: Vec<u8>,
        position: u64,
        slot: u32,
        deadline_ms: u32,
        arg: Vec<u8>,
        trace: Option<Context>,
    }
}

crate::wire! {
    struct SettledCursor {
        handle: u64,
        epoch: u64,
        through: u64,
    }
}

crate::wire! {
    enum Freshness {
        0 => Primary,
        1 => AtLeast(f0: StorePosition),
        2 => BoundedStale(f0: u64),
    }
}

crate::wire! {
    struct Caller {
        issuer: u8,
        subject: Vec<u8>,
    }
}

crate::wire! {
    struct CallCredit {
        calls: u64,
        byte_count: u64,
        share_calls: u32,
        share_bytes: u64,
    }
}

crate::wire! {
    struct QueueLimits {
        item_bytes: u32,
        positions: u32,
        retained_bytes: u64,
    }
}

crate::wire! {
    enum Entry {
        0 => Ready(f0: u32),
        1 => Resolve(f0: u32, f1: Vec<u8>),
        2 => Gone,
    }
}

crate::wire! {
    enum Server {
        0 => Holder,
        1 => Reader,
    }
}

crate::wire! {
    enum Group {
        0 => Complete(f0: u32, f1: Vec<u8>, f2: Vec<Row>, f3: Vec<SlotCover>),
        1 => Delta(f0: u32, f1: Option<Vec<u8>>, f2: Vec<Row>, f3: Vec<GroupEvent>, f4: Vec<SlotCover>),
    }
}

crate::wire! {
    struct Row {
        slot: u16,
        key: Vec<u8>,
        value: Option<Vec<u8>>,
    }
}

crate::wire! {
    struct SlotCover {
        slot: u16,
        cover: Coverage,
    }
}

crate::wire! {
    enum Coverage {
        0 => Opaque,
        1 => Covered(f0: Vec<KeySpan>, f1: Option<u64>),
    }
}

crate::wire! {
    struct KeySpan {
        lo: Option<Vec<u8>>,
        hi: Option<Vec<u8>>,
    }
}

crate::wire! {
    struct GroupEvent {
        order: u32,
        payload: Vec<u8>,
    }
}

crate::wire! {
    struct Done {
        stream: StreamId,
        p: u64,
        outcome: Outcome,
    }
}

crate::wire! {
    enum Outcome {
        0 => Returned(f0: Vec<u8>),
        1 => Failed(f0: Fault),
        2 => Refused(f0: Refusal),
        3 => Abandoned,
        4 => InDoubt,
    }
}

crate::wire! {
    enum Fault {
        0 => Raised(f0: u32),
        1 => OutOfBytes(f0: Room),
        2 => OutOfTime(f0: u64),
        3 => Gone,
        4 => Conflict(f0: String),
        5 => ReplyMax(f0: ReplyOver),
    }
}

crate::wire! {
    struct Room {
        requested: u64,
        available: u64,
    }
}

crate::wire! {
    struct ReplyOver {
        reply_max: u64,
        size: u64,
    }
}

crate::wire! {
    enum Refusal {
        0 => NoEntry,
        1 => Malformed(f0: Bad),
        2 => Overloaded,
        3 => Deadline,
        4 => Budget(f0: Room),
        5 => NotAllowed,
        6 => RequestMismatch,
        7 => HistoryUnavailable,
        8 => StreamFuture(f0: u64),
        9 => Behind(f0: StorePosition),
        10 => RoomMembershipQuota(f0: u32),
    }
}

crate::wire! {
    struct Bad {
        kind: u32,
        at: u64,
    }
}

crate::wire! {
    struct LocalDone {
        id: u64,
        outcome: Outcome,
    }
}

crate::wire! {
    struct QueueReply {
        send_id: u64,
        handle: u64,
        epoch: u64,
        position: u64,
        result: QueueResult,
    }
}

crate::wire! {
    enum QueueResult {
        0 => Decided(f0: Outcome),
        1 => OnceDecided(f0: Outcome),
        2 => RetryNumbered(f0: Outcome),
        3 => RetryOnce(f0: Outcome),
        4 => Settled(f0: u64),
    }
}

crate::wire! {
    struct Round {
        advances: Vec<(u64, Option<u64>,)>,
        due: Vec<u32>,
    }
}

crate::wire! {
    enum Part {
        0 => Waiting(f0: u32, f1: RoomFullReason),
        1 => Complete(f0: u32, f1: Option<u32>, f2: RoomUpdate),
        2 => Delta(f0: u32, f1: RoomUpdate),
    }
}

crate::wire! {
    enum RoomFullReason {
        0 => RoomSeats,
        1 => RosterBytes,
        2 => PeerIds,
        3 => AdmissionIds,
    }
}

crate::wire! {
    struct RoomUpdate {
        incarnation: (u64, u64,),
        revision: u64,
        snapshot: bool,
        joined: Vec<(u32, Caller,)>,
        states: Vec<(u32, Option<Vec<u8>>,)>,
        msgs: Vec<(u32, bool, Vec<u8>,)>,
        left: Vec<u32>,
        gap: u32,
        lost: u32,
    }
}

crate::wire! {
    struct ResumeQueue {
        history: StoreId,
        branch: u32,
        stream: StreamId,
        binding: QueueBinding,
        epoch: u64,
        settled: Option<u64>,
        allocated: Option<u64>,
        genesis: bool,
        pending: Vec<QueuePendingSize>,
    }
}

crate::wire! {
    struct ProtocolTuple1 {
        item0: u8,
        item1: u8,
        item2: u8,
        item3: u8,
        item4: u8,
        item5: u8,
        item6: u8,
        item7: u8,
        item8: u8,
        item9: u8,
        item10: u8,
        item11: u8,
        item12: u8,
        item13: u8,
        item14: u8,
        item15: u8,
    }
}

crate::wire! {
    struct QueueBinding {
        generation: ProtocolTuple1,
        token: ProtocolTuple1,
    }
}

crate::wire! {
    struct QueuePendingSize {
        slot: u32,
        argument_bytes: u32,
        request_bytes: u64,
    }
}

crate::wire! {
    enum QueuePlacementStatus {
        0 => Owned(f0: u64, f1: Option<u64>, f2: Option<u64>),
        1 => OwnershipLost,
        2 => HistoryMissing,
        3 => InvalidCursor,
        4 => QueueFull,
        5 => TooEarly(f0: u64),
        6 => QueueCapacity(f0: u64, f1: u64, f2: u64),
    }
}

crate::wire! {
    enum Capability {
        0 => SessionMemory,
        1 => CrashDurable,
        2 => Live,
    }
}

crate::wire! {
    struct Budget {
        bytes: u64,
        work: u64,
    }
}

crate::wire! {
    struct Open {
        required: Vec<Capability>,
        hard: Budget,
        reserve: Budget,
    }
}

crate::wire! {
    struct Scope {
        place: Vec<u8>,
        history: Vec<u8>,
        principal: Caller,
    }
}

crate::wire! {
    struct Position {
        stream: StreamId,
        p: u64,
    }
}

crate::wire! {
    enum FateOutcome {
        0 => Runner(f0: Outcome, f1: u64),
        1 => LocallyUnknown,
        2 => LocalRefusal(f0: String),
    }
}

crate::wire! {
    enum IntentPhase {
        0 => Queued,
        1 => Preparing,
        2 => Persisted(f0: u64),
        3 => Sent(f0: u64),
        4 => Retained(f0: FateOutcome),
    }
}

crate::wire! {
    struct PendingIntent {
        intent: Vec<u8>,
        queue: Vec<u8>,
        order: u64,
        entry: Want,
        arguments: Vec<u8>,
        phase: IntentPhase,
    }
}

crate::wire! {
    struct Fate {
        intent: Vec<u8>,
        outcome: FateOutcome,
    }
}

crate::wire! {
    struct RecoveryIdentity {
        scope: Scope,
        intent: Vec<u8>,
        position: Position,
    }
}

crate::wire! {
    struct CapacityEnd {
        required: Budget,
        hard: Budget,
        owed: Vec<RecoveryIdentity>,
    }
}

crate::wire! {
    enum EndReason {
        0 => Subscription(f0: u32, f1: Outcome),
        1 => Closed,
        2 => Capacity(f0: CapacityEnd),
        3 => CapabilityUnavailable(f0: Capability),
        4 => Malformed,
        5 => Fenced,
        6 => StorageUnavailable,
    }
}

crate::wire! {
    struct PublishedBatch {
        version: Option<u64>,
        groups: Vec<Group>,
        fates: Vec<Fate>,
    }
}

crate::wire! {
    struct PublishedGap {
        after: Option<u64>,
        handles: Vec<u32>,
        fates: Vec<Fate>,
    }
}

crate::wire! {
    struct PublishedEnd {
        reason: EndReason,
        fates: Vec<Fate>,
    }
}

crate::wire! {
    enum Publication {
        0 => Batch(f0: PublishedBatch),
        1 => Gap(f0: PublishedGap),
        2 => Ended(f0: PublishedEnd),
        3 => Room(f0: Vec<Part>),
        4 => Latest(f0: StreamId, f1: Option<(u64, Vec<u8>,)>),
    }
}

crate::wire! {
    struct Page {
        id: u64,
        unit: Publication,
    }
}

crate::wire! {
    enum PullResult {
        0 => Empty,
        1 => NeedBudget(f0: Budget),
        2 => Page(f0: Page),
    }
}

crate::wire! {
    enum HostCommand {
        0 => Open(f0: Open),
        1 => Call(f0: Vec<u8>, f1: Want, f2: Vec<u8>, f3: Option<u32>, f4: Vec<u8>),
        2 => Subscribe(f0: u32, f1: Want, f2: Vec<u8>),
        3 => Unsubscribe(f0: u32),
        4 => Set(f0: u32, f1: Option<Vec<u8>>),
        5 => Send(f0: u32, f1: Option<u32>, f2: Vec<u8>),
        6 => Detach(f0: Vec<u8>),
        7 => Pull(f0: Budget),
        8 => Release(f0: u64),
        9 => Close,
        10 => Reconnect,
        11 => Acknowledge(f0: Vec<u8>),
        12 => Latest(f0: StreamId),
    }
}

crate::wire! {
    struct StreamState {
        stream: StreamId,
        next: u64,
        retired: bool,
        pending: Option<PendingIntent>,
    }
}

crate::wire! {
    struct RecoverySnapshot {
        generation: u64,
        streams: Vec<StreamState>,
    }
}

crate::wire! {
    struct StorageWrite {
        lease: u64,
        streams: Vec<StreamState>,
    }
}

crate::wire! {
    enum StoreRequest {
        0 => Acquire(f0: Scope),
        1 => Persist(f0: StorageWrite),
        2 => Settle(f0: StorageWrite, f1: Vec<Fate>),
        3 => Release(f0: u64),
    }
}

crate::wire! {
    enum DriverRequest {
        0 => Connect,
        1 => Send(f0: Frame),
        2 => Hangup,
        3 => Clock,
        4 => WaitUntil(f0: u64),
        5 => Credential,
        6 => Storage(f0: StoreRequest),
    }
}

crate::wire! {
    struct StepEffect {
        operation: u64,
        request: DriverRequest,
    }
}

crate::wire! {
    enum Completion {
        0 => Done,
        1 => Time(f0: u64),
        2 => Credential(f0: Option<Vec<u8>>),
        3 => Acquired(f0: u64, f1: RecoverySnapshot),
        4 => Fenced,
        5 => Failed(f0: String),
    }
}

crate::wire! {
    enum StepInput {
        0 => Host(f0: HostCommand),
        1 => Received(f0: u64, f1: Frame),
        2 => Lost(f0: u64, f1: u32),
        3 => Completed(f0: u64, f1: Completion),
        4 => LeaseLost(f0: u64),
    }
}

crate::wire! {
    struct StepOutput {
        effects: Vec<StepEffect>,
        pull: Option<PullResult>,
        refusal: Option<EndReason>,
    }
}
