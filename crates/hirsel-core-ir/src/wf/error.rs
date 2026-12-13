use crate::decode::DecodeLimit;

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Invalid(String),
    Own(Refusal),
    Limit(DecodeLimit),
}

impl Error {
    pub(super) fn within(self, prefix: impl std::fmt::Display) -> Self {
        match self {
            Self::Invalid(msg) => Self::Invalid(format!("{prefix}: {msg}")),
            Self::Own(refusal) => Self::Own(refusal.within(prefix)),
            Self::Limit(limit) => Self::Limit(limit),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(reason) => f.write_str(reason),
            Self::Own(refusal) => refusal.fmt(f),
            Self::Limit(limit) => write!(f, "verification limit: {limit:?}"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefusalKind {
    UseDropped,
    UseDroppedThrough,
    PacketReadDropped,
    DropViewParam,
    DropDerived,
    DoubleDrop,
    SlotAfterEnd,
    SliceIntoDropping,
    ReturnsSlotPointer,
    ReturnsLocalAnchor,
    ReturnsDroppedAnchor,
    EntryEdgePointer,
    MutOverlapsArgument,
    MutOverlapsCallee,
    MoveNotPlain,
    AnchorsNoDest,
    AnchorsNotAscending,
    AnchorNotAddress,
    OwningCopy,
    ScopedEscape,
    UseAfterConsume,
    DoubleConsume,
    ForgedOwner,
    ModeJoin,
    BorrowEscape,
    StaleBorrow,
    WriteThroughShared,
    SharedPayloadWrite,
    LenWord,
    ElementHole,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refusal {
    pub kind: RefusalKind,
    pub block: Option<u32>,
    text: String,
}

impl Refusal {
    pub(super) fn new(kind: RefusalKind, text: String) -> Self {
        Self {
            kind,
            block: None,
            text,
        }
    }

    pub(super) fn in_block(self, bi: usize) -> Self {
        Self {
            block: Some(bi as u32),
            text: format!("b{bi}: {}", self.text),
            ..self
        }
    }

    pub(super) fn within(self, prefix: impl std::fmt::Display) -> Self {
        Self {
            text: format!("{prefix}: {}", self.text),
            ..self
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

#[cfg_attr(test, track_caller)]
pub(super) fn refuse(
    ok: bool,
    kind: RefusalKind,
    msg: impl FnOnce() -> String,
) -> Result<(), Refusal> {
    #[cfg(test)]
    let ok = ok || super::guard_kill::silenced(std::panic::Location::caller());
    if ok {
        Ok(())
    } else {
        Err(Refusal::new(kind, msg()))
    }
}
