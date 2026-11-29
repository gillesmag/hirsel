//! Place-specific types and placement identity shared by SDK emitters.
use super::{
    DeclaredCollection, Describe, Error, Exported, Hook, HttpBinding, QuerySlot, Recovery, Schema,
    stub_paths,
};
use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Compute,
    Transact,
    Query,
    Granted,
    Room,
    Event,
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

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SlotKind {
    Table,
    Cell,
    Log,
}

#[derive(Serialize)]
pub struct RoomBinding {
    pub state: Schema,
    pub message: Schema,
    pub peers: u32,
    pub state_max: u32,
    pub message_max: u32,
}

pub struct BindingEntry<'a> {
    pub kind: EntryKind,
    pub path: Vec<String>,
    pub identity: &'a [u8],
    pub revision: &'a [u8],
    pub recovery: Option<Recovery>,
    pub args_fp: u64,
    pub result_fp: u64,
    pub args: Schema,
    pub result: Schema,
    pub slots: Vec<QuerySlot>,
    pub room: Option<RoomBinding>,
    pub event_payload: Option<Schema>,
}

impl<'a> BindingEntry<'a> {
    fn new(entry: &'a Exported, path: Vec<String>) -> Result<Self, Error> {
        let kind = EntryKind::try_from(entry.kind)?;
        let mut room = None;
        let mut event_payload = None;
        let query = match kind {
            EntryKind::Room => {
                let live = entry.room_schemas()?;
                room = Some(RoomBinding {
                    state: live.state,
                    message: live.message,
                    peers: live.peers,
                    state_max: live.state_max,
                    message_max: live.message_max,
                });
                Some(live.query)
            }
            EntryKind::Event => {
                let event = entry.event_schemas()?;
                event_payload = Some(event.payload);
                Some(event.query)
            }
            EntryKind::Query => Some(entry.query_schemas()?),
            _ => None,
        };
        let (result, slots) = match query {
            Some(query) => (query.value, query.slots),
            None => (Schema::read(&entry.result)?, Vec::new()),
        };
        let args = Schema::read(&entry.args)?;
        if args.is_key() || result.is_key() {
            return Err("Malformed: entry needs value schemas".into());
        }
        Ok(Self {
            kind,
            path,
            identity: &entry.identity,
            revision: &entry.revision,
            recovery: entry.recovery,
            args_fp: entry.args_fp,
            result_fp: entry.result_fp,
            args,
            result,
            slots,
            room,
            event_payload,
        })
    }

    /// Runner entry_key, used by HTTP route descriptions.
    pub fn placement_key(&self) -> Vec<u8> {
        let mut key = self.identity.to_vec();
        key.extend(self.args_fp.to_le_bytes());
        key.extend(self.result_fp.to_le_bytes());
        key.push(match self.recovery {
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
