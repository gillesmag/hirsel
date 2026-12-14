#[cfg(test)]
hirsel_guard::install!();

pub mod outcome;

pub const CODEGEN_REMARK_SECTION: &str = ".debug_hirsel_remarks";
pub const SOURCE_DIGEST_SECTION: &str = ".debug_hirsel_source_digests";

pub const MAGIC: [u8; 8] = *b"HIRSOBS4";
pub const HEADER_BYTES: usize = 20;
/// One whole record, including its header. This is a stream-format limit, not
/// a transport chunk size.
pub const RECORD_BYTES: usize = 64 * 1024;
pub const PAYLOAD_BYTES: usize = RECORD_BYTES - HEADER_BYTES;

macro_rules! kinds {
    ($($(#[$doc:meta])* $name:ident = $value:expr,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u16)]
        pub enum Kind {
            $($(#[$doc])* $name = $value,)*
        }

        impl Kind {
            pub const fn from_wire(kind: u16) -> Option<Self> {
                $(if kind == Self::$name as u16 {
                    return Some(Self::$name);
                })*
                None
            }
        }
    };
}

kinds! {
    Task = 1,
    State = 2,
    DispatchBegin = 3,
    DispatchEnd = 4,
    Wake = 5,
    HostBegin = 6,
    HostEnd = 7,
    IoBegin = 8,
    IoCallback = 9,
    IoPending = 10,
    IoEnd = 11,
    Mapping = 12,
    /// A sampled thread's stack: its thread id, the period in nanoseconds,
    /// flags (bit 0: truncated), the interrupted PC and each return address.
    CpuSample = 13,
    /// Loaded-code frames for the preceding sample: thread id, then per owned frame
    /// its sample address index, text offset, and two digest-prefix words.
    CodeFrames = 14,
    Alloc = 16,
    Peak = 17,
    BudgetScope = 18,
    ScopeStack = 19,
    MemoryMeta = 20,
    SlackMember = 21,
    ResidentSnapshot = 22,
    ResidentMember = 23,
    /// A stage boundary owned by one entity: stage, edge, entity kind, entity
    /// id, width, bytes and reason.
    Mark = 24,
    /// Membership: member kind and id, then container kind and id.
    Link = 25,
    /// A Unit's scheduling state: unit, state, cause and pending eligible work.
    UnitState = 26,
    /// A counter delta charged to one entity: counter, entity kind, entity id
    /// and value.
    Counter = 27,
    /// Records the writer dropped since its last stored record: cause, count
    /// and the first and last drop times.
    Gap = 28,
    /// A Unit's cumulative time in one scheduling state since the capture
    /// began, as the scheduler measured it: unit, state, cause, nanoseconds
    /// and entries. A later record replaces the earlier total for the same
    /// unit, state and cause.
    UnitTime = 29,
    End = u16::MAX - 1,
    Loss = u16::MAX,
}

impl Kind {
    pub const fn is_memory(self) -> bool {
        matches!(
            self,
            Self::Alloc
                | Self::Peak
                | Self::BudgetScope
                | Self::ScopeStack
                | Self::MemoryMeta
                | Self::SlackMember
                | Self::ResidentSnapshot
                | Self::ResidentMember
        )
    }

    /// Records a capture without `--tasks` still keeps.
    pub const fn is_untimed(self) -> bool {
        self.is_memory() || matches!(self, Self::CpuSample | Self::CodeFrames | Self::Gap)
    }
}

macro_rules! vocabulary {
    ($($(#[$doc:meta])* $ty:ident { $($name:ident = $value:literal => $text:literal,)* })*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u64)]
        pub enum $ty {
            $($name = $value,)*
        }

        impl $ty {
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$name => $text,)*
                }
            }

            pub fn from_wire(code: u64) -> Option<Self> {
                match code {
                    $($value => Some(Self::$name),)*
                    _ => None,
                }
            }
        }
    )*};
}

vocabulary! {
    /// What a bounded numeric join ID names. IDs carry no payload.
    Entity {
        Request = 1 => "request",
        Unit = 2 => "unit",
        Task = 3 => "task",
        Batch = 4 => "batch",
        Group = 5 => "group",
        Sync = 6 => "sync",
        DurablePrefix = 7 => "durable_prefix",
        Reply = 8 => "reply",
    }
    Stage {
        Request = 1 => "request",
        SdkSubmit = 2 => "sdk_submit",
        Issue = 3 => "issue",
        SocketWrite = 4 => "socket_write",
        SocketRead = 5 => "socket_read",
        FrontAdmit = 6 => "front_admit",
        Serve = 7 => "serve",
        HeadQueue = 8 => "head_queue",
        HeadRun = 9 => "head_run",
        Store = 10 => "store",
        Cut = 11 => "cut",
        Seal = 12 => "seal",
        LogIssue = 13 => "log_issue",
        LogSync = 14 => "log_sync",
        DurableRelease = 15 => "durable_release",
        Output = 16 => "output",
        Receipt = 17 => "receipt",
        Resolve = 18 => "resolve",
        Refill = 19 => "refill",
    }
    Edge {
        Point = 0 => "point",
        Begin = 1 => "begin",
        End = 2 => "end",
    }
    UnitState {
        Running = 1 => "running",
        Runnable = 2 => "runnable",
        Blocked = 3 => "blocked",
        Idle = 4 => "idle",
        Ended = 5 => "ended",
    }
    UnitCause {
        None = 0 => "",
        Wake = 1 => "wake",
        Timer = 2 => "timer",
        Vacate = 3 => "vacate",
        Reply = 4 => "reply",
        Sync = 5 => "sync",
        Credit = 6 => "credit",
    }
    Counter {
        Operations = 1 => "operations",
        Turns = 2 => "turns",
        Wakes = 3 => "wakes",
        Frames = 4 => "frames",
        Bytes = 5 => "bytes",
        Hashes = 6 => "hashes",
        Copies = 7 => "copies",
        Allocs = 8 => "allocs",
        JournalGroups = 9 => "journal_groups",
        Syncs = 10 => "syncs",
        CutEvents = 11 => "cut_events",
    }
    MarkReason {
        None = 0 => "",
        Commit = 1 => "commit",
        Rollback = 2 => "rollback",
        Refused = 3 => "refused",
        Abandoned = 4 => "abandoned",
    }
    /// Why the writer dropped records. `Lost`: both chunks awaited the drain.
    /// `Omitted`: the record exceeds a chunk, or was emitted while the
    /// thread's writer was already in use.
    GapCause {
        Lost = 1 => "lost",
        Omitted = 2 => "omitted",
    }
}

pub fn payload_bytes(words: usize, bytes: usize) -> Option<usize> {
    words
        .checked_mul(8)?
        .checked_add(bytes)
        .filter(|&size| size <= PAYLOAD_BYTES)
}
