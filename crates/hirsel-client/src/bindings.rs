//! What a generated Place binding tells the kernel: its identity, and how to check the bytes of
//! each entry's arguments, results, rows, events and Room values.
use crate::codec::{Codec, CodecError, Wire, decode_key_prefix};
use crate::protocol::{HostCommand, Row, RowKeyTable, Want};
use std::marker::PhantomData;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    Table,
    Cell,
    Log,
    Groups,
    SeqTable,
}

/// Whether the Place publishes a slot's key boundaries. An opaque slot answers only `rows`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disclosure {
    Opaque,
    Disclosed,
}

/// Whether a client may save a query's result. A host can restrict it further.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retention {
    Volatile,
    Cached,
    Pinnable { max_bytes: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotDescriptor {
    pub name: &'static str,
    pub kind: SlotKind,
    pub disclosure: Disclosure,
}

/// Which scoped reads a slot answers, fixed by its kind and disclosure.
pub mod access {
    pub struct Opaque;
    /// A disclosed table, sequence table or groups slot.
    pub struct Keyed;
    pub struct Log;
    pub struct Cell;

    /// `point` and `range` over a disclosed key space.
    pub trait Ordered {}
    impl Ordered for Keyed {}
    impl Ordered for Log {}

    /// `tail` over a disclosed log suffix.
    pub trait Suffix {}
    impl Suffix for Log {}

    /// `cell` over a disclosed cell.
    pub trait Unit {}
    impl Unit for Cell {}
}

/// A typed handle on one slot of one query. `Access` decides which scoped reads accept it.
pub struct Slot<Key, Value, Access> {
    pub index: u16,
    pub name: &'static str,
    marker: PhantomData<fn() -> (Key, Value, Access)>,
}

impl<Key, Value, Access> Slot<Key, Value, Access> {
    pub const fn new(index: u16, name: &'static str) -> Self {
        Self {
            index,
            name,
            marker: PhantomData,
        }
    }
}

impl<Key, Value, Access> Clone for Slot<Key, Value, Access> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<Key, Value, Access> Copy for Slot<Key, Value, Access> {}

/// An endpoint of a scoped range, in the slot's ordered key encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bound<Key> {
    Unbounded,
    Included(Key),
    Excluded(Key),
}

/// The public input a read lacks. It names only the published slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Demand {
    pub slot: u16,
}

/// A scoped read over one image: a value proved by that image, or the public data it lacks.
/// An authorized miss is `Known(None)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read<T> {
    Known(T),
    NeedsData(Demand),
}

/// Reads over one immutable query image, each answered only within the published domain.
pub trait Scope {
    type Arguments;

    fn arguments(&self) -> &Self::Arguments;
    fn rows<Key: Wire, Value: Wire, Access>(
        &self,
        slot: Slot<Key, Value, Access>,
    ) -> Read<Vec<Value>>;
    fn point<Key: Wire, Value: Wire, Access: access::Ordered>(
        &self,
        slot: Slot<Key, Value, Access>,
        key: &Key,
    ) -> Read<Option<Value>>;
    fn range<Key: Wire, Value: Wire, Access: access::Ordered>(
        &self,
        slot: Slot<Key, Value, Access>,
        lo: Bound<Key>,
        hi: Bound<Key>,
    ) -> Read<Vec<Value>>;
    fn tail<Key: Wire, Value: Wire, Access: access::Suffix>(
        &self,
        slot: Slot<Key, Value, Access>,
        n: u64,
    ) -> Read<Vec<Value>>;
    fn cell<Key: Wire, Value: Wire, Access: access::Unit>(
        &self,
        slot: Slot<Key, Value, Access>,
    ) -> Read<Option<Value>>;
}

/// What this client does with a local view of a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalCapability {
    pub scoped_reads: bool,
    pub offline_reopen: bool,
    pub execution: bool,
}

/// This client keeps no local view: it answers no scoped read, reopens nothing offline and
/// runs no local rule. A pin on it is `Unsupported`.
pub const LOCAL_CAPABILITY: LocalCapability = LocalCapability {
    scoped_reads: false,
    offline_reopen: false,
    execution: false,
};

pub struct QueryBinding<Arguments, Value> {
    pub index: usize,
    pub arguments: Codec<Arguments>,
    pub value: Codec<Value>,
    pub slots: &'static [SlotDescriptor],
    pub retention: Retention,
}

impl<Arguments: Wire, Value: Wire> QueryBinding<Arguments, Value> {
    pub const fn new(
        index: usize,
        arguments: Codec<Arguments>,
        value: Codec<Value>,
        slots: &'static [SlotDescriptor],
        retention: Retention,
    ) -> Self {
        Self {
            index,
            arguments,
            value,
            slots,
            retention,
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
