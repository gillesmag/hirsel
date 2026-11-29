use hirsel_rt_kernel::{provider::IoError, recording::fault::Fault};

/// Section 5.3: open refuses before anything runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    Build,
    Code,
    Revision,
    Arg,
    Limit,
    Damaged(u64),
    HeaderTooLarge,
    /// `--unit` names no stream the tape holds.
    NoUnit,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenError {
    Refused(Refusal),
    /// The tape file could not be created, read or written.
    Io(IoError),
    /// The header block itself is cut or breaks the grammar.
    Unreadable(Fault),
}
