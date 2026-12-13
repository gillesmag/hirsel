use super::super::{HostOp, TypeId};
use super::RtOp;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Wait {
    Host(HostOp),
    Join { r: TypeId },
    ConnSend { item: TypeId },
    ConnReceive { item: TypeId },
}

impl Wait {
    pub fn row(self) -> RtOp {
        match self {
            Wait::Host(op) => RtOp::Host(op),
            Wait::Join { r } => RtOp::Join { r },
            Wait::ConnSend { item } => RtOp::ConnSend { item },
            Wait::ConnReceive { item } => RtOp::ConnReceive { item },
        }
    }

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
