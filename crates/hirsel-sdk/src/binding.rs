//! Place-specific types and placement identity shared by SDK emitters.
use super::{
    DeclaredCollection, Describe, Error, Exported, Hook, HttpBinding, QuerySlot, Recovery, Schema,
    stub_paths,
};
use serde::Serialize;

/// An entry's kind. Describe carries it as a number; `try_from` and `tag` are
/// the only places that number appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Compute,
    Transact,
    Query,
    Granted,
    Room,
    Event,
}

impl EntryKind {
    pub fn tag(self) -> u32 {
        match self {
            Self::Compute => 0,
            Self::Transact => 1,
            Self::Query => 2,
            Self::Granted => 3,
            Self::Room => 4,
            Self::Event => 5,
        }
    }
}

impl TryFrom<u32> for EntryKind {
    type Error = Error;
    fn try_from(tag: u32) -> Result<Self, Error> {
        Ok(match tag {
            0 => Self::Compute,
            1 => Self::Transact,
            2 => Self::Query,
            3 => Self::Granted,
            4 => Self::Room,
            5 => Self::Event,
            _ => return Err("Malformed: entry kind".into()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SlotKind {
    Table,
    Cell,
    Log,
    Groups,
    SeqTable,
}

impl TryFrom<u32> for SlotKind {
    type Error = Error;
    fn try_from(tag: u32) -> Result<Self, Error> {
        Ok(match tag {
            0 => Self::Table,
            1 => Self::Cell,
            2 => Self::Log,
            3 => Self::Groups,
            4 => Self::SeqTable,
            _ => return Err("Malformed: slot kind".into()),
        })
    }
}

#[derive(Serialize)]
pub struct RoomBinding {
    pub state: Schema,
    pub message: Schema,
    pub peers: u32,
    pub state_max: u32,
    pub message_max: u32,
}

/// A subscribable entry's value and row slots.
pub struct QueryBinding {
    pub value: Schema,
    pub slots: Vec<QuerySlot>,
}

/// What an entry of each kind carries beyond the fields every entry has.
pub enum EntryBinding {
    Compute {
        result: Schema,
    },
    Transact {
        result: Schema,
        recovery: Recovery,
    },
    Granted {
        result: Schema,
    },
    Query(QueryBinding),
    Room {
        query: QueryBinding,
        room: RoomBinding,
    },
    Event {
        query: QueryBinding,
        payload: Schema,
    },
}

pub struct BindingEntry<'a> {
    pub path: Vec<String>,
    pub identity: &'a [u8],
    pub revision: &'a [u8],
    pub args_fp: u64,
    pub result_fp: u64,
    pub args: Schema,
    pub binding: EntryBinding,
}

impl<'a> BindingEntry<'a> {
    fn new(entry: &'a Exported, path: Vec<String>) -> Result<Self, Error> {
        let result = || Schema::read(&entry.result);
        let binding = match (entry.kind, entry.recovery) {
            (EntryKind::Compute, None) => EntryBinding::Compute { result: result()? },
            (EntryKind::Granted, None) => EntryBinding::Granted { result: result()? },
            (EntryKind::Transact, Some(recovery)) => EntryBinding::Transact {
                result: result()?,
                recovery,
            },
            (EntryKind::Query, None) => EntryBinding::Query(entry.query_schemas()?),
            (EntryKind::Room, None) => {
                let (query, room) = entry.room_schemas()?;
                EntryBinding::Room { query, room }
            }
            (EntryKind::Event, None) => {
                let (query, payload) = entry.event_schemas()?;
                EntryBinding::Event { query, payload }
            }
            _ => return Err("Malformed: entry recovery option".into()),
        };
        let entry = Self {
            path,
            identity: &entry.identity,
            revision: &entry.revision,
            args_fp: entry.args_fp,
            result_fp: entry.result_fp,
            args: Schema::read(&entry.args)?,
            binding,
        };
        if entry.args.is_key() || entry.result().is_key() {
            return Err("Malformed: entry needs value schemas".into());
        }
        Ok(entry)
    }

    pub fn kind(&self) -> EntryKind {
        match self.binding {
            EntryBinding::Compute { .. } => EntryKind::Compute,
            EntryBinding::Transact { .. } => EntryKind::Transact,
            EntryBinding::Granted { .. } => EntryKind::Granted,
            EntryBinding::Query(_) => EntryKind::Query,
            EntryBinding::Room { .. } => EntryKind::Room,
            EntryBinding::Event { .. } => EntryKind::Event,
        }
    }

    /// A call's result, or a subscribable entry's value.
    pub fn result(&self) -> &Schema {
        match &self.binding {
            EntryBinding::Compute { result }
            | EntryBinding::Transact { result, .. }
            | EntryBinding::Granted { result } => result,
            EntryBinding::Query(query)
            | EntryBinding::Room { query, .. }
            | EntryBinding::Event { query, .. } => &query.value,
        }
    }

    pub fn recovery(&self) -> Option<Recovery> {
        match self.binding {
            EntryBinding::Transact { recovery, .. } => Some(recovery),
            _ => None,
        }
    }

    pub fn slots(&self) -> &[QuerySlot] {
        match &self.binding {
            EntryBinding::Query(query)
            | EntryBinding::Room { query, .. }
            | EntryBinding::Event { query, .. } => &query.slots,
            _ => &[],
        }
    }

    /// Runner entry_key, used by HTTP route descriptions.
    pub fn placement_key(&self) -> Vec<u8> {
        let mut key = self.identity.to_vec();
        key.extend(self.args_fp.to_le_bytes());
        key.extend(self.result_fp.to_le_bytes());
        key.push(match self.recovery() {
            None => 0,
            Some(Recovery::Recovered) => 1,
            Some(Recovery::Unrecovered) => 2,
            Some(Recovery::Participating) => 3,
        });
        key
    }
}

pub struct BindingIr<'a> {
    pub entries: Vec<BindingEntry<'a>>,
    pub digest: &'a [u8],
    pub target: &'a str,
    pub n_place: u64,
    pub revision: &'a [u8],
    pub tables: &'a [DeclaredCollection],
    pub hooks: &'a [Hook],
    pub bindings: &'a [HttpBinding],
}

impl<'a> BindingIr<'a> {
    pub fn from_describe(describe: &'a Describe) -> Result<Self, Error> {
        let entries = describe
            .exported
            .iter()
            .zip(stub_paths(describe)?)
            .map(|(entry, path)| BindingEntry::new(entry, path))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            entries,
            digest: &describe.digest,
            target: &describe.target,
            n_place: describe.n_place,
            revision: &describe.revision,
            tables: &describe.tables,
            hooks: &describe.hooks,
            bindings: &describe.bindings,
        })
    }
}
