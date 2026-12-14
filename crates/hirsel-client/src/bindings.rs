//! What a generated Place binding tells the kernel: its identity, and how to check the bytes of
//! each entry's arguments, results, rows, events and Room values.
use crate::codec::{Codec, CodecError, Wire, decode_key_prefix};
use crate::protocol::{HostCommand, Row, RowKeyTable, Want};

pub type Validation = fn(&[u8]) -> Result<(), CodecError>;

#[derive(Clone, Copy)]
pub struct SlotValidation {
    pub key: Validation,
    pub value: Validation,
}

#[derive(Clone, Copy)]
pub enum EntryRole {
    Call,
    Granted,
    Query,
    Event(Validation),
    Room {
        state: Validation,
        message: Validation,
    },
}

impl EntryRole {
    pub(crate) fn accepts_call(self) -> bool {
        matches!(self, Self::Call | Self::Granted)
    }
}

#[derive(Clone)]
pub struct EntryValidation {
    pub want: Want,
    pub arguments: Validation,
    pub result: Validation,
    pub slots: Vec<SlotValidation>,
    pub role: EntryRole,
}

impl EntryValidation {
    pub(crate) fn validate(&self, row: &Row) -> Result<(), CodecError> {
        let slot = self
            .slots
            .get(usize::from(row.slot))
            .ok_or(CodecError::InvalidTag)?;
        let (_, consumed) = decode_key_prefix::<RowKeyTable>(&row.key)?;
        (slot.key)(&row.key[consumed..])?;
        match &row.value {
            Some(value) => (slot.value)(value),
            None => Ok(()),
        }
    }
}

#[derive(Clone)]
pub struct PlaceConfiguration {
    pub digest: Vec<u8>,
    pub target: String,
    pub allowance: u64,
    pub entries: Vec<EntryValidation>,
}

/// An entry a host calls: `index` is its place in the configuration's entries.
pub struct CallBinding<Arguments, Returned> {
    pub index: usize,
    pub arguments: Codec<Arguments>,
    pub result: Codec<Returned>,
}

impl<Arguments: Wire, Returned: Wire> CallBinding<Arguments, Returned> {
    pub const fn new(index: usize, arguments: Codec<Arguments>, result: Codec<Returned>) -> Self {
        Self {
            index,
            arguments,
            result,
        }
    }

    pub fn command(
        &self,
        place: &PlaceConfiguration,
        intent: Vec<u8>,
        arguments: &Arguments,
        deadline_ms: u32,
    ) -> Result<HostCommand, CodecError> {
        self.queued(place, intent, arguments, deadline_ms, Vec::new())
    }

    /// A call on the owned queue the host names `queue` (CLIENT-SPEC section 6).
    pub fn queued(
        &self,
        place: &PlaceConfiguration,
        intent: Vec<u8>,
        arguments: &Arguments,
        deadline_ms: u32,
        queue: Vec<u8>,
    ) -> Result<HostCommand, CodecError> {
        Ok(HostCommand::Call(
            intent,
            place.entries[self.index].want.clone(),
            self.arguments.encode(arguments)?,
            Some(deadline_ms),
            queue,
        ))
    }
}

pub struct QueryBinding<Arguments, Value> {
    pub index: usize,
    pub arguments: Codec<Arguments>,
    pub value: Codec<Value>,
}

impl<Arguments: Wire, Value: Wire> QueryBinding<Arguments, Value> {
    pub const fn new(index: usize, arguments: Codec<Arguments>, value: Codec<Value>) -> Self {
        Self {
            index,
            arguments,
            value,
        }
    }

    pub fn command(
        &self,
        place: &PlaceConfiguration,
        handle: u32,
        arguments: &Arguments,
    ) -> Result<HostCommand, CodecError> {
        Ok(HostCommand::Subscribe(
            handle,
            place.entries[self.index].want.clone(),
            self.arguments.encode(arguments)?,
        ))
    }
}

pub struct EventBinding<Arguments, Value, Payload> {
    pub query: QueryBinding<Arguments, Value>,
    pub payload: Codec<Payload>,
}

impl<Arguments: Wire, Value: Wire, Payload: Wire> EventBinding<Arguments, Value, Payload> {
    pub const fn new(query: QueryBinding<Arguments, Value>, payload: Codec<Payload>) -> Self {
        Self { query, payload }
    }
}

pub struct RoomBinding<Arguments, Value, State, Message> {
    pub query: QueryBinding<Arguments, Value>,
    pub state: Codec<State>,
    pub message: Codec<Message>,
}

impl<Arguments: Wire, Value: Wire, State: Wire, Message: Wire>
    RoomBinding<Arguments, Value, State, Message>
{
    pub const fn new(
        query: QueryBinding<Arguments, Value>,
        state: Codec<State>,
        message: Codec<Message>,
    ) -> Self {
        Self {
            query,
            state,
            message,
        }
    }
}
