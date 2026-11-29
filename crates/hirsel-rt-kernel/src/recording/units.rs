//! What a unit's replay hands its scheduler from the unit's own stream.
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
