//! Checked server observations for a taken Dir call, in home stream order.
use crate::{Args, Corrupt, Cursor, put_varint};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum CallAction {
    Payload = 0,
    Fill = 1,
    Reply = 2,
    Drop = 3,
}

/// The observation identifies the mount and call and checks the server's
/// inputs. The result carries payload validity, fill room, or reply status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallObservation {
    pub mount: u64,
    pub call: u64,
    pub action: CallAction,
    pub args: Args,
    pub result: CallResult,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallResult {
    Settled,
    Success(u64),
    Capacity { requested: u64, available: u64 },
    Failed,
}

impl CallObservation {
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        put_varint(out, self.mount);
        put_varint(out, self.call);
        out.push(self.action as u8);
        self.args.encode(out);
        match self.result {
            CallResult::Settled => out.push(0),
            CallResult::Success(value) => {
                out.push(1);
                put_varint(out, value);
            }
            CallResult::Capacity {
                requested,
                available,
            } => {
                out.push(2);
                put_varint(out, requested);
                put_varint(out, available);
            }
            CallResult::Failed => out.push(3),
        }
    }

    pub(super) fn decode(c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        let mount = c.varint()?;
        let call = c.varint()?;
        let action = match c.u8()? {
            0 => CallAction::Payload,
            1 => CallAction::Fill,
            2 => CallAction::Reply,
            3 => CallAction::Drop,
            _ => return Err(Corrupt),
        };
        let args = Args::decode(c)?;
        let result = match c.u8()? {
            0 if action != CallAction::Drop => CallResult::Settled,
            1 => {
                let value = c.varint()?;
                if action != CallAction::Fill && value != 0 {
                    return Err(Corrupt);
                }
                CallResult::Success(value)
            }
            2 if matches!(action, CallAction::Fill | CallAction::Reply) => {
                let requested = c.varint()?;
                let available = c.varint()?;
                if requested <= available {
                    return Err(Corrupt);
                }
                CallResult::Capacity {
                    requested,
                    available,
                }
            }
            3 if action == CallAction::Reply => CallResult::Failed,
            _ => return Err(Corrupt),
        };
        if mount == 0 || args.recorded_spare().is_some() {
            return Err(Corrupt);
        }
        Ok(Self {
            mount,
            call,
            action,
            args,
            result,
        })
    }
}
