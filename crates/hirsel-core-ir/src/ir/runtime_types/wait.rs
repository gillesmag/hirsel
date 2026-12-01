use super::super::{HostOp, TypeId};
use super::RtOp;

/// The waits with a returnable row ([`RtOp::Returnable`]), each the stackful
/// row [`Wait::row`] with the child word in front.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Wait {
    /// An owned provider wait (one with [`HostOp::returnable_symbol`]).
    Host(HostOp),
    Join {
        r: TypeId,
    },
    ConnSend {
        item: TypeId,
    },
    ConnReceive {
        item: TypeId,
    },
}

impl Wait {
    /// The stackful row this wait wraps.
    pub fn row(self) -> RtOp {
        match self {
            Wait::Host(op) => RtOp::Host(op),
            Wait::Join { r } => RtOp::Join { r },
            Wait::ConnSend { item } => RtOp::ConnSend { item },
            Wait::ConnReceive { item } => RtOp::ConnReceive { item },
        }
    }

    /// The returnable wait of a stackful row, if it has one.
    pub fn of(row: RtOp) -> Option<Wait> {
        Some(match row {
            RtOp::Host(op) if op.returnable_symbol().is_some() => Wait::Host(op),
            RtOp::Join { r } => Wait::Join { r },
            RtOp::ConnSend { item } => Wait::ConnSend { item },
            RtOp::ConnReceive { item } => Wait::ConnReceive { item },
            _ => return None,
        })
    }
}
