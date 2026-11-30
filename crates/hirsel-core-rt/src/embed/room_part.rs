//! Room Part kinds and their wire tags (RUNNER-SPEC section 3).
use super::codec::{Caller, DecodeErr, Reader, Writer};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum RoomFullReason {
    RoomSeats,
    RosterBytes,
    PeerIds,
    AdmissionIds,
}

impl RoomFullReason {
    pub fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeErr> {
        match r.take_u32()? {
            0 => Ok(Self::RoomSeats),
            1 => Ok(Self::RosterBytes),
            2 => Ok(Self::PeerIds),
            3 => Ok(Self::AdmissionIds),
            _ => Err(DecodeErr("invalid room full reason")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PartKind {
    Complete(Option<u32>),
    Delta,
    Waiting(RoomFullReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub sub: u32,
    pub kind: PartKind,
    pub incarnation: (u64, u64),
    pub revision: u64,
    pub snapshot: bool,
    pub joined: Vec<(u32, Caller)>,
    pub states: Vec<(u32, Option<Vec<u8>>)>,
    pub msgs: Vec<(u32, bool, Vec<u8>)>,
    pub left: Vec<u32>,
    pub gap: u32,
    pub lost: u32,
}

impl PartKind {
    pub(super) fn encode(&self, w: &mut Writer) {
        match *self {
            PartKind::Complete(you) => {
                w.put_u32(0);
                w.put_option(you.as_ref(), |w, &id| w.put_u32(id));
            }
            PartKind::Delta => w.put_u32(1),
            PartKind::Waiting(reason) => {
                w.put_u32(2);
                w.put_u32(reason as u32);
            }
        }
    }
    pub(super) fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeErr> {
        Ok(match r.take_u32()? {
            0 => PartKind::Complete(r.take_option(|r| r.take_u32())?),
            1 => PartKind::Delta,
            2 => PartKind::Waiting(RoomFullReason::decode(r)?),
            _ => return Err(DecodeErr("invalid room part tag")),
        })
    }
}
