//! Recorded inputs consumed by a recomputed operation.
use super::{CallObservation, Corrupt, Cursor, put_bytes, put_varint};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WakeReason {
    Ready = 0,
    Deadline = 1,
}

impl WakeReason {
    pub(super) fn read(c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        match c.u8()? {
            0 => Ok(Self::Ready),
            1 => Ok(Self::Deadline),
            _ => Err(Corrupt),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Phase {
    Admission = 0,
    Wait = 1,
    Issue = 2,
    Resume = 3,
    Abort = 4,
    Delivery = 5,
    Entry = 6,
}

impl Phase {
    pub(super) fn read(c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        match c.u8()? {
            0 => Ok(Self::Admission),
            1 => Ok(Self::Wait),
            2 => Ok(Self::Issue),
            3 => Ok(Self::Resume),
            4 => Ok(Self::Abort),
            5 => Ok(Self::Delivery),
            6 => Ok(Self::Entry),
            _ => Err(Corrupt),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Deadline {
    Passed = 0,
    Timer = 1,
    Provider = 2,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Observation {
    Deadline {
        op: u8,
        clock: u64,
        at: u64,
        answer: Deadline,
    },
    Handles {
        op: u8,
        count: u64,
        reserved: bool,
    },
    Alignment {
        op: u8,
        required: u64,
        aligned: bool,
    },
    BootStamp {
        entry: Vec<u8>,
        nanos: u64,
    },
    DirCall(CallObservation),
    ClockArm {
        op: u8,
        clock: u64,
        at: u64,
        retire: bool,
    },
}

impl Observation {
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Deadline {
                op,
                clock,
                at,
                answer,
            } => {
                out.extend([0, *op]);
                put_varint(out, *clock);
                out.extend(at.to_le_bytes());
                out.push(*answer as u8);
            }
            Self::Handles {
                op,
                count,
                reserved,
            } => {
                out.extend([1, *op]);
                put_varint(out, *count);
                out.push(u8::from(*reserved));
            }
            Self::Alignment {
                op,
                required,
                aligned,
            } => {
                out.extend([2, *op]);
                put_varint(out, *required);
                out.push(u8::from(*aligned));
            }
            Self::BootStamp { entry, nanos } => {
                out.push(3);
                put_bytes(out, entry);
                out.extend(nanos.to_le_bytes());
            }
            Self::DirCall(call) => {
                out.push(5);
                call.encode(out);
            }
            Self::ClockArm {
                op,
                clock,
                at,
                retire,
            } => {
                out.extend([4, *op]);
                put_varint(out, *clock);
                out.extend(at.to_le_bytes());
                out.push(u8::from(*retire));
            }
        }
    }

    pub(super) fn decode(phase: Phase, c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        let query = c.u8()?;
        if (phase == Phase::Entry) != (query == 3) {
            return Err(Corrupt);
        }
        let flag = |c: &mut Cursor<'_>| match c.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Corrupt),
        };
        Ok(match query {
            0 => Self::Deadline {
                op: c.u8()?,
                clock: c.varint()?,
                at: c.u64()?,
                answer: match c.u8()? {
                    0 => Deadline::Passed,
                    1 => Deadline::Timer,
                    2 => Deadline::Provider,
                    _ => return Err(Corrupt),
                },
            },
            1 => Self::Handles {
                op: c.u8()?,
                count: c.varint()?,
                reserved: flag(c)?,
            },
            2 => Self::Alignment {
                op: c.u8()?,
                required: c.varint()?,
                aligned: flag(c)?,
            },
            3 => Self::BootStamp {
                entry: c.bytes()?.to_vec(),
                nanos: c.u64()?,
            },
            5 if phase == Phase::Issue => Self::DirCall(CallObservation::decode(c)?),
            4 => Self::ClockArm {
                op: c.u8()?,
                clock: c.varint()?,
                at: c.u64()?,
                retire: flag(c)?,
            },
            _ => return Err(Corrupt),
        })
    }
}
