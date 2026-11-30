//! Place-specific types and placement identity shared by SDK emitters.
use super::{
    DeclaredCollection, Describe, Error, Exported, Hook, HttpBinding, QuerySlot, Recovery, Schema,
    stub_paths,
};
use serde::Serialize;

/// An enum that Describe carries as a number and the manifest as a name.
/// `try_from` is the only place that number appears.
macro_rules! wire_enum {
    ($(#[$meta:meta])* $name:ident($repr:ty, $what:literal) {
        $($tag:literal => $variant:ident = $text:literal,)+
    }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name {
            $($variant,)+
        }

        impl $name {
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }

        impl TryFrom<$repr> for $name {
            type Error = $crate::Error;
            fn try_from(tag: $repr) -> Result<Self, $crate::Error> {
                Ok(match tag {
                    $($tag => Self::$variant,)+
                    _ => return Err(concat!("Malformed: ", $what).into()),
                })
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.name())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                match String::deserialize(deserializer)?.as_str() {
                    $($text => Ok(Self::$variant),)+
                    _ => Err(serde::de::Error::custom(concat!("Malformed: ", $what))),
                }
            }
        }
    };
}
pub(crate) use wire_enum;

wire_enum! {
    EntryKind(u32, "entry kind") {
        0 => Compute = "compute",
        1 => Transact = "transact",
        2 => Query = "query",
        3 => Granted = "granted",
        4 => Room = "room",
        5 => Event = "event",
    }
}

wire_enum! {
    SlotKind(u32, "slot kind") {
        0 => Table = "table",
        1 => Cell = "cell",
        2 => Log = "log",
        3 => Groups = "groups",
        4 => SeqTable = "seqtable",
    }
}

wire_enum! {
    /// A declared collection's kind, from the Store catalog's kind byte.
    CollectionKind(u8, "collection kind") {
        1 => Table = "table",
        2 => Index = "index",
        3 => Cell = "cell",
        4 => Log = "log",
        5 => Blobs = "blobs",
        6 => SeqTable = "seqtable",
    }
}

wire_enum! {
    HookRole(u32, "session hook role") {
        0 => Connect = "connect",
        1 => Disconnect = "disconnect",
    }
}

#[derive(Serialize)]
pub struct RoomBinding {
    pub state: Schema,
    pub message: Schema,
    pub peers: u32,
    pub spokes: u32,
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
