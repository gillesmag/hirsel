//! The Batch group union (RUNNER-SPEC §3 "Groups").

use super::codec::Row;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GroupEvent {
    pub order: u32,
    pub payload: Vec<u8>,
}

/// One subscription's part of a Batch (RUNNER-SPEC §3 "Groups"). A `Complete` replaces the
/// image from empty. A `Delta` applies to the image held, and only it carries occurrences.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Group {
    Complete {
        sub: u32,
        value: Vec<u8>,
        rows: Vec<Row>,
    },
    Delta {
        sub: u32,
        value: Option<Vec<u8>>,
        rows: Vec<Row>,
        events: Vec<GroupEvent>,
    },
}

impl Group {
    pub fn sub(&self) -> u32 {
        match self {
            Self::Complete { sub, .. } | Self::Delta { sub, .. } => *sub,
        }
    }
    pub fn rows(&self) -> &[Row] {
        match self {
            Self::Complete { rows, .. } | Self::Delta { rows, .. } => rows,
        }
    }
    /// The value this group sets, or `None` when a Delta leaves it unchanged.
    pub fn value(&self) -> Option<&[u8]> {
        match self {
            Self::Complete { value, .. } => Some(value),
            Self::Delta { value, .. } => value.as_deref(),
        }
    }
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Complete { .. })
    }
}
