//! A unit's operations as its recording takes them, and what its replay
//! hands its scheduler from the unit's own stream. The recorder linked into
//! the run defines each operation declared here.
use super::group::Group;
use crate::{
    Context,
    cause::Cause,
    unit::{cross::Cross, sockets::CrossingSockets},
};
use hirsel_core_net::Sockets;

unsafe extern "Rust" {
    /// `shared.new`: the node's ordinal in its home stream, and its payload's
    /// layout for the snapshots that carry it out.
    #[link_name = "hirsel_rt_recording_shared_new"]
    pub safe fn shared_new(group: Option<Group>, node: usize, payload: &Cross);

    /// If `conn` is a replay stand-in connection, the `(stream, ordinal)` it stands for.
    #[link_name = "hirsel_rt_recording_stand_in_of"]
    pub safe fn stand_in_of(conn: usize) -> Option<(u32, u64)>;

    /// `conn.new`: the connection's ordinal, then its first client's. `room`
    /// is its capacity, its room in bytes and its item's logical size.
    #[link_name = "hirsel_rt_recording_conn_new"]
    pub safe fn conn_new(
        group: Option<Group>,
        conn: usize,
        client: usize,
        item: &Cross,
        room: (u64, u64, u64),
    );

    /// `conn.client`: a new client ordinal.
    #[link_name = "hirsel_rt_recording_client_new"]
    pub safe fn client_new(group: Option<Group>, client: usize);

    /// A client's drop: its `CLOSE`.
    #[link_name = "hirsel_rt_recording_client_drop"]
    pub safe fn client_drop(group: Option<Group>, client: usize);

    /// An inbox's drop: its `CLOSE`.
    #[link_name = "hirsel_rt_recording_inbox_drop"]
    pub safe fn inbox_drop(group: Option<Group>, conn: usize);

    /// A cleaned connection's retained charge, its header and the bytes
    /// retained, which its last release names.
    #[link_name = "hirsel_rt_recording_retained"]
    pub safe fn retained(conn: usize, charge: (u64, u64));

    /// A connection's record is freed: nothing can name its address again.
    #[link_name = "hirsel_rt_recording_conn_freed"]
    pub safe fn conn_freed(conn: usize);

    /// A send, or why it is not recorded: `CONN_SEND` or `CONN_TRY_SEND` as an
    /// `OP` with its outcome, or a waiting `CONN_SEND`'s `ISSUE` (`waiting` its id).
    #[link_name = "hirsel_rt_recording_send"]
    pub safe fn send(
        group: Option<Group>,
        op: u8,
        item: Result<(u64, Vec<u8>), &'static str>,
        outcome: Option<u64>,
        waiting: Option<u32>,
    );

    /// `UNIT_CANCEL` on a helper handle.
    #[link_name = "hirsel_rt_recording_cancel"]
    pub safe fn cancel(group: Option<Group>, key: usize);

    /// A send's item as a value, from the sender's live item; with the client's
    /// ordinal, or why the send is not recorded. Its capability words resolve
    /// through `context`, the sending unit's own: a context without host files
    /// (a model unit) resolves none, and a capability word left unresolved cuts
    /// the send.
    /// # Safety
    /// `item` is the client's connection's initialized item; `context` is live.
    #[link_name = "hirsel_rt_recording_send_item"]
    pub fn send_item(
        group: Option<Group>,
        context: *const Context,
        client: usize,
        conn: usize,
        item: *const u8,
        sockets: Option<&CrossingSockets>,
    ) -> Option<Result<(u64, Vec<u8>), &'static str>>;

    /// One `TAKE`, at a scheduler pump or the in-operation point last reached.
    /// # Safety
    /// An item's `flat` and `content` are its connection's live packed item, and
    /// its `files` are null or the receiving unit's host files, reached only
    /// from that unit's thread.
    #[link_name = "hirsel_rt_recording_take"]
    pub fn take(group: Option<Group>, pump: bool, arrival: Arrival<'_>);
}

/// A helper's outcome as its owner's end `TAKE` holds it. The recorder that
/// wrote the helper's `END` made it, and reads it back at the take.
pub struct EndTake(pub Box<dyn std::any::Any + Send>);

/// A helper's own recording, when its spawner's unit records.
pub trait Helper {
    /// The helper's tape group. A helper whose stream is cut at its entry has none.
    fn group(&self) -> Option<Group>;

    /// The spawning unit's `UNIT_SPAWN` of this helper, whose handle is `key`.
    fn record_spawn(&self, key: usize);

    /// Bind the recording to the helper's host files: designate its entry's
    /// capabilities in their registry, carry its taped sockets and secrets
    /// there, and install the routes of the sockets its entry delivered.
    /// # Safety
    /// `files` is the helper's host files, live for the helper's lifetime.
    unsafe fn bind_files(&self, files: *mut Sockets);

    /// Write the helper's `END` as `join` delivers it: its result, or its
    /// causes. Its scheduler has stopped, so no other frame follows. Returns
    /// the outcome for the parent's end `TAKE`, or why it has none. The
    /// result's capabilities and `Secret` words resolve through `context`, the
    /// helper's, and its registry. `residual` is its step grant's unused
    /// part (MEM-30), which the owner's take carries back to the donor.
    /// # Safety
    /// `result` holds an initialized `R` of `bytes` bytes, with `owners`,
    /// when `failed` is false; `context` and its host files are live.
    #[allow(clippy::too_many_arguments)]
    unsafe fn end(
        &self,
        failed: bool,
        causes: &[&Cause],
        result: *const u8,
        bytes: u64,
        owners: &[[u64; 4]],
        context: *const Context,
        sockets: Option<&CrossingSockets>,
        residual: u64,
    ) -> Result<EndTake, &'static str>;
}

/// The arrivals a language unit takes, as its `TAKE` bodies need them.
#[derive(Clone, Copy)]
pub enum Arrival<'a> {
    Item {
        conn: usize,
        flat: *const u8,
        content: *const u8,
        /// The receiving unit's host files, or null: their registry
        /// designates the item's capability words on this unit's cell.
        files: *mut Sockets,
        /// The item's sockets in transit.
        sockets: Option<&'a CrossingSockets>,
    },
    Close(usize),
    SealAnswer(usize),
    /// A waiting send's settlement: 0 `Accepted`, 1 `Closed`, 2 `Withdrawn`.
    Settlement(u32, u8),
    HelperEnd {
        key: usize,
        outcome: &'a Result<EndTake, &'static str>,
        /// The owner's host files, or null, where a capability in the
        /// result is designated: reached only from the owner's thread.
        files: *mut Sockets,
        /// Kept connections and `Shared` nodes by address, with their amounts.
        survivors: &'a [(usize, u64)],
        /// Kept `Secret` designations, sealed bytes, key objects, registry
        /// entries and UDP pools, by name.
        charges: &'a [hirsel_tape_format::Survivor],
        /// Why other survivors cannot be named, if there are any.
        unnamed: Option<&'static str>,
    },
    LastRelease(usize),
    /// A `Shared` node's last release, by the node's address.
    SharedRelease(usize),
    Cancel,
    /// What this build does not take into a recording.
    Unrecorded(&'static str),
}

/// A replaying unit's operations, checked against its own stream.
pub mod replay {
    use super::{Due, Group, ReplayedSend, Sockets};

    unsafe extern "Rust" {
        /// A replayed `UNIT_SPAWN` with its arguments, or why this build does not
        /// replay it: checked as a provider issue is. The helper's handle takes its
        /// ordinal, and the helper starts nothing: its stream replays as its own
        /// unit. A delivered stream the tape does not hold is that child's verdict
        /// `Truncated at 0`, unless the unit replays alone; the spawner goes on.
        #[link_name = "hirsel_rt_replay_spawn"]
        pub safe fn spawn(group: Option<Group>, key: usize, args: Result<Vec<u8>, &'static str>);

        /// The `TAKE` due at this take point (`pump`: a scheduler pump, kind 1), if
        /// the stream's next frame is one: what it delivers. `layout` gives a helper
        /// handle's result layout by its key. A take this point passed, one naming
        /// no helper of the unit, or a result of another layout are checked before
        /// delivery. A capability that arrives is granted in the registry of
        /// `files`, and the routes of the sockets that arrive are installed there.
        /// # Safety
        /// `files` is null or the unit's live host files, reached only from
        /// the unit's thread.
        #[link_name = "hirsel_rt_replay_due"]
        pub fn due(
            group: Group,
            pump: bool,
            layout: &dyn Fn(usize) -> Option<(u64, Vec<[u64; 4]>)>,
            files: *mut Sockets,
        ) -> Option<Due>;

        /// A replayed `UNIT_CANCEL` on helper `key`, checked as an issue. The
        /// helper's own stream holds its cancel take, so the request reaches nothing.
        #[link_name = "hirsel_rt_replay_cancel"]
        pub safe fn cancel(group: Option<Group>, key: usize);

        /// A replayed send's `CONN_SEND` or `CONN_TRY_SEND`, checked as an issue
        /// with the item its client sends: its recorded outcome (`OP`) or waiting id
        /// (`ISSUE`), or None once the replay has ended. The send delivers nothing;
        /// the receiving unit takes the item from its own `TAKE`.
        #[link_name = "hirsel_rt_replay_send"]
        pub safe fn send(
            group: Option<Group>,
            op: u8,
            item: Result<(u64, Vec<u8>), &'static str>,
        ) -> Option<ReplayedSend>;

        /// End the replay at what this build does not replay of a take.
        #[link_name = "hirsel_rt_replay_refuse_take"]
        pub safe fn refuse_take(group: Option<Group>, why: &'static str);

        /// End the replay `Diverged(Take)` at the take frame just consumed.
        #[link_name = "hirsel_rt_replay_diverged_take"]
        pub safe fn diverged_take(group: Option<Group>, why: &'static str);

        /// Keep a helper end's named survivor charges in the owner's replay state.
        #[link_name = "hirsel_rt_replay_keep_survivors"]
        pub safe fn keep_survivors(
            group: Option<Group>,
            survivors: Vec<(hirsel_tape_format::SurvivorName, crate::funding::Payer, u64)>,
        );

        /// Refund any kept survivor charges still held when a replaying unit ends.
        #[link_name = "hirsel_rt_replay_drain_survivors"]
        pub safe fn drain_survivors(group: Option<Group>);

        /// Whether a replaying waiting send `id` settled `Withdrawn` at the next frame,
        /// so the cancelled sender observes cancellation before taking the settlement.
        #[link_name = "hirsel_rt_replay_withdraw_wins"]
        pub safe fn withdraw_wins(group: Option<Group>, id: u32) -> bool;

        /// Whether the next fold, just after a stand-in client's `CLOSE`, takes
        /// the last release of that connection. A client sent back to its home
        /// stream also arrives as a stand-in. Its real release has already been
        /// published by the departing client and waits for this operation's fold.
        #[link_name = "hirsel_rt_replay_is_last_release_due"]
        pub safe fn is_last_release_due(group: Option<Group>, stream: u32, ordinal: u64) -> bool;
    }
}

/// Outcome of a replayed `CONN_SEND` or `CONN_TRY_SEND`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReplayedSend {
    /// Immediate outcome from an `OP` frame (0 Accepted, 1 Closed/Full, 2 Closed).
    Immediate(u64),
    /// Waiting send from a `CONN_SEND` `ISSUE` frame: its synthetic id in
    /// `LangUnit::sends`, resolved later by its settlement `TAKE` (tag 3).
    Waiting(u32),
}

/// Outcome of a recorded settlement `TAKE` (tag 3).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettlementOutcome {
    Accepted,
    Closed,
    Withdrawn,
}

/// What a recorded notice for one of the unit's own connections is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Close,
    SealAnswer,
    /// With the connection's header and the unused room past it, as the
    /// recorder writes them from the retained charge.
    LastRelease {
        header: u64,
        unused: u64,
    },
}

/// A cause of a helper's recorded failure, as the owner's join delivers it.
pub struct DueCause {
    pub kind: u8,
    pub site: u64,
    /// `Fail`'s text and its `String` capacity (0 for static text).
    pub message: Vec<u8>,
    pub capacity: u64,
    /// `Capacity`'s requested and available bytes.
    pub bytes: (u64, u64),
}

/// What a recorded `TAKE` delivers now.
pub enum Due {
    /// A helper's end: the handle's key, its packed result or its causes,
    /// its unused step grant, and the survivor charges its owner keeps.
    End {
        key: usize,
        outcome: Result<Vec<u8>, Vec<DueCause>>,
        residual: u64,
        survivors: Vec<hirsel_tape_format::Survivor>,
    },
    /// A cancellation request for the unit's root.
    Cancel,
    /// An item on the unit's own connection, by its address: its flat bytes.
    Item { conn: usize, flat: Vec<u8> },
    /// A notice for the unit's own connection, by its address.
    Notice { conn: usize, notice: Notice },
    /// A `Shared` node homed in this unit, by its address, to clean now.
    SharedRelease(usize),
    /// A kept survivor charge from an ended helper, to refund now.
    ReleaseSurvivor {
        payer: crate::funding::Payer,
        bytes: u64,
    },
    /// A waiting send's recorded settlement: its synthetic id and outcome.
    Settlement { id: u32, outcome: SettlementOutcome },
}
