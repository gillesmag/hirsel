//! Place-specific types and placement identity shared by SDK emitters.
use super::{
    DeclaredCollection, Describe, Error, ExportKey, Exported, Hook, HttpBinding, QuerySlot,
    Recovery, Schema,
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

wire_enum! {
    /// Whether a slot's key boundaries are published. Only a disclosed slot answers exact
    /// reads beyond its returned rows.
    Disclosure(u32, "slot disclosure") {
        0 => Opaque = "opaque",
        1 => Disclosed = "disclosed",
    }
}

/// Whether a client may save a query's result, declared once for the whole result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retention {
    Volatile,
    Cached,
    Pinnable { max_bytes: u64 },
}

#[derive(Serialize, serde::Deserialize)]
#[serde(tag = "tag", rename_all = "lowercase")]
enum RetentionJson {
    Volatile,
    Cached,
    Pinnable { max_bytes: String },
}

impl Serialize for Retention {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Volatile => RetentionJson::Volatile,
            Self::Cached => RetentionJson::Cached,
            Self::Pinnable { max_bytes } => RetentionJson::Pinnable {
                max_bytes: max_bytes.to_string(),
            },
        }
        .serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for Retention {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let malformed = || serde::de::Error::custom("Malformed: query retention");
        Ok(match RetentionJson::deserialize(deserializer)? {
            RetentionJson::Volatile => Self::Volatile,
            RetentionJson::Cached => Self::Cached,
            RetentionJson::Pinnable { max_bytes } => Self::Pinnable {
                max_bytes: max_bytes
                    .parse()
                    .ok()
                    .filter(|bytes| *bytes > 0)
                    .ok_or_else(malformed)?,
            },
        })
    }
}

/// A subscribable entry's value, row slots and result retention.
pub struct QueryBinding {
    pub value: Schema,
    pub slots: Vec<QuerySlot>,
    pub retention: Retention,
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

impl EntryBinding {
    pub fn kind(&self) -> EntryKind {
        match self {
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
        match self {
            EntryBinding::Compute { result }
            | EntryBinding::Transact { result, .. }
            | EntryBinding::Granted { result } => result,
            EntryBinding::Query(query)
            | EntryBinding::Room { query, .. }
            | EntryBinding::Event { query, .. } => &query.value,
        }
    }

    pub fn recovery(&self) -> Option<Recovery> {
        match self {
            EntryBinding::Transact { recovery, .. } => Some(*recovery),
            _ => None,
        }
    }

    pub fn slots(&self) -> &[QuerySlot] {
        match self {
            EntryBinding::Query(query)
            | EntryBinding::Room { query, .. }
            | EntryBinding::Event { query, .. } => &query.slots,
            _ => &[],
        }
    }

    pub fn retention(&self) -> Option<Retention> {
        match self {
            EntryBinding::Query(query)
            | EntryBinding::Room { query, .. }
            | EntryBinding::Event { query, .. } => Some(query.retention),
            _ => None,
        }
    }
}

/// Which exact reads a slot answers beyond its returned rows (`rows` is always available).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotAccess {
    Opaque,
    /// `point` and `range` over a disclosed table, sequence table or groups.
    Keyed,
    /// `point`, `range` and `tail` over a disclosed log.
    Log,
    /// `cell` over a disclosed cell.
    Cell,
}

impl SlotAccess {
    pub fn of(kind: SlotKind, disclosure: Disclosure) -> Self {
        match (disclosure, kind) {
            (Disclosure::Opaque, _) => Self::Opaque,
            (Disclosure::Disclosed, SlotKind::Cell) => Self::Cell,
            (Disclosure::Disclosed, SlotKind::Log) => Self::Log,
            (Disclosure::Disclosed, SlotKind::Table | SlotKind::Groups | SlotKind::SeqTable) => {
                Self::Keyed
            }
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Opaque => "Opaque",
            Self::Keyed => "Keyed",
            Self::Log => "Log",
            Self::Cell => "Cell",
        }
    }
}

pub struct BindingEntry<'a> {
    pub key: ExportKey,
    pub identity: &'a [u8],
    pub revision: &'a [u8],
    pub args_fp: u64,
    pub result_fp: u64,
    pub args: &'a Schema,
    pub binding: &'a EntryBinding,
}

/// How a native Hirsel decoded slot indexes its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKeyIndex {
    /// The decoded key satisfies Hirsel's `key` bound and indexes `Map[K, Arc[Row[K, V]]]` directly.
    TypedKey,
    /// The decoded key has a SEM-10 ordered codec without a Hirsel `key` bound; the slot indexes
    /// canonical ordered suffix `Bytes` (`Map[Bytes, Arc[Row[K, V]]]`) and encodes lookup keys internally.
    EncodedSuffix,
}

impl QuerySlot {
    pub fn access(&self) -> SlotAccess {
        SlotAccess::of(self.kind, self.disclosure)
    }

    pub fn key_index(&self) -> SlotKeyIndex {
        if self.kind == SlotKind::Cell || self.key.is_hirsel_key() {
            SlotKeyIndex::TypedKey
        } else {
            SlotKeyIndex::EncodedSuffix
        }
    }
}

impl Schema {
    /// Whether the Hirsel type emitted for this schema satisfies Hirsel's `key` bound (OWN-4).
    pub fn is_hirsel_key(&self) -> bool {
        let mut active = vec![false; self.definitions.len()];
        schema_node_is_key(&self.root, &self.definitions, &mut active)
    }

    /// Whether the Hirsel type emitted for this schema has a compiler-synthesized
    /// `std.codec.key_of()` ordered key codec (`ordered_codec.rs`).
    pub fn supports_ordered_key_of(&self) -> bool {
        let mut active = vec![false; self.definitions.len()];
        schema_node_supports_key_of(&self.root, &self.definitions, &mut active)
    }

    /// Whether the Hirsel type emitted for this schema is a moving (`own`) type rather than `plain`.
    pub fn is_moving(&self) -> bool {
        let mut active = vec![false; self.definitions.len()];
        schema_node_is_moving(&self.root, &self.definitions, &mut active)
    }
}

pub(crate) fn schema_node_is_moving(
    expr: &serde_json::Value,
    definitions: &[serde_json::Value],
    active: &mut [bool],
) -> bool {
    match expr[0].as_u64() {
        Some(0..=12 | 20) => false,
        Some(13 | 14 | 15) => true,
        Some(16 | 21) => schema_node_is_moving(&expr[1], definitions, active),
        Some(17) => {
            schema_node_is_moving(&expr[1], definitions, active)
                || schema_node_is_moving(&expr[2], definitions, active)
        }
        Some(18) => expr[1].as_array().is_some_and(|parts| {
            parts
                .iter()
                .any(|p| schema_node_is_moving(p, definitions, active))
        }),
        Some(19) => {
            let Some(index) = expr[1].as_u64().and_then(|i| usize::try_from(i).ok()) else {
                return true;
            };
            let Some(def) = definitions.get(index) else {
                return true;
            };
            // Recursive nominal types are wrapped in Box[Name], which is moving.
            if active[index] {
                return true;
            }
            active[index] = true;
            let moving = match def["kind"].as_u64() {
                Some(0) => def["body"].as_array().is_some_and(|fields| {
                    fields
                        .iter()
                        .filter(|f| f["removed"] != true)
                        .any(|f| schema_node_is_moving(&f["type"], definitions, active))
                }),
                Some(1) => def["body"].as_array().is_some_and(|variants| {
                    variants.iter().filter(|v| v["removed"] != true).any(|v| {
                        v["fields"].as_array().is_some_and(|fields| {
                            fields
                                .iter()
                                .any(|f| schema_node_is_moving(f, definitions, active))
                        })
                    })
                }),
                Some(2) => schema_node_is_moving(&def["body"], definitions, active),
                _ => true,
            };
            active[index] = false;
            moving
        }
        _ => true,
    }
}

fn schema_node_is_key(
    expr: &serde_json::Value,
    definitions: &[serde_json::Value],
    active: &mut [bool],
) -> bool {
    match expr[0].as_u64() {
        Some(0..=10 | 13 | 20) => true,
        Some(11 | 12 | 15) => false,
        Some(14 | 16 | 21) => schema_node_is_key(&expr[1], definitions, active),
        Some(17) => {
            schema_node_is_key(&expr[1], definitions, active)
                && schema_node_is_key(&expr[2], definitions, active)
        }
        Some(18) => expr[1].as_array().is_some_and(|parts| {
            parts
                .iter()
                .all(|p| schema_node_is_key(p, definitions, active))
        }),
        Some(19) => {
            let Some(index) = expr[1].as_u64().and_then(|i| usize::try_from(i).ok()) else {
                return false;
            };
            let Some(def) = definitions.get(index) else {
                return false;
            };
            if active[index] {
                return true;
            }
            active[index] = true;
            let ok = match def["kind"].as_u64() {
                Some(0) => def["body"].as_array().is_some_and(|fields| {
                    fields
                        .iter()
                        .filter(|f| f["removed"] != true)
                        .all(|f| schema_node_is_key(&f["type"], definitions, active))
                }),
                Some(1) => def["body"].as_array().is_some_and(|variants| {
                    variants.iter().filter(|v| v["removed"] != true).all(|v| {
                        v["fields"].as_array().is_some_and(|fields| {
                            fields
                                .iter()
                                .all(|f| schema_node_is_key(f, definitions, active))
                        })
                    })
                }),
                Some(2) => schema_node_is_key(&def["body"], definitions, active),
                _ => false,
            };
            active[index] = false;
            ok
        }
        _ => false,
    }
}

fn schema_node_supports_key_of(
    expr: &serde_json::Value,
    definitions: &[serde_json::Value],
    active: &mut [bool],
) -> bool {
    match expr[0].as_u64() {
        Some(0 | 1 | 3..=10 | 13) => true,
        Some(14) => expr[1][0].as_u64() == Some(3),
        Some(18) => expr[1].as_array().is_some_and(|parts| {
            parts
                .iter()
                .all(|p| schema_node_supports_key_of(p, definitions, active))
        }),
        Some(21) => schema_node_supports_key_of(&expr[1], definitions, active),
        Some(19) => {
            let Some(index) = expr[1].as_u64().and_then(|i| usize::try_from(i).ok()) else {
                return false;
            };
            let Some(def) = definitions.get(index) else {
                return false;
            };
            if active[index] {
                return false;
            }
            active[index] = true;
            let ok = match def["kind"].as_u64() {
                Some(0) => def["body"].as_array().is_some_and(|fields| {
                    fields
                        .iter()
                        .filter(|f| f["removed"] != true)
                        .all(|f| schema_node_supports_key_of(&f["type"], definitions, active))
                }),
                Some(2) => schema_node_supports_key_of(&def["body"], definitions, active),
                _ => false,
            };
            active[index] = false;
            ok
        }
        _ => false,
    }
}

impl<'a> BindingEntry<'a> {
    fn new(entry: &'a Exported, key: ExportKey) -> Self {
        Self {
            key,
            identity: &entry.identity,
            revision: &entry.revision,
            args_fp: entry.args_fp,
            result_fp: entry.result_fp,
            args: &entry.args,
            binding: &entry.binding,
        }
    }

    pub fn kind(&self) -> EntryKind {
        self.binding.kind()
    }

    pub fn result(&self) -> &Schema {
        self.binding.result()
    }

    pub fn recovery(&self) -> Option<Recovery> {
        self.binding.recovery()
    }

    pub fn slots(&self) -> &[QuerySlot] {
        self.binding.slots()
    }

    /// Runner entry_key, used by HTTP route descriptions.
    pub fn placement_key(&self) -> Vec<u8> {
        placement_key(self.identity, self.args_fp, self.result_fp, self.recovery())
    }
}

impl Exported {
    pub(super) fn placement_key(&self) -> Vec<u8> {
        placement_key(
            &self.identity,
            self.args_fp,
            self.result_fp,
            self.recovery(),
        )
    }
}

fn placement_key(identity: &[u8], args: u64, result: u64, recovery: Option<Recovery>) -> Vec<u8> {
    let mut key = identity.to_vec();
    key.extend(args.to_le_bytes());
    key.extend(result.to_le_bytes());
    key.push(match recovery {
        None => 0,
        Some(Recovery::Recovered) => 1,
        Some(Recovery::Unrecovered) => 2,
        Some(Recovery::Participating) => 3,
    });
    key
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
            .zip(describe.export_keys()?)
            .map(|(entry, key)| BindingEntry::new(entry, key))
            .collect();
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
