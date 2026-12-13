//! Place member objects across builds, and their emission on several threads.
//!
//! A unit's object is stored in the user's content store under its place-unit
//! key ([`super::place_members::Members::units`]), with the cleanup objects
//! it requires and the items its binding added, so a later build of any
//! process takes it without emitting. The content store's collector bounds
//! these records with everything else it holds (`store::collect`).
//!
//! Emission is a function of the key alone, so the misses of one build are
//! emitted on [`hirsel_guard::in_order`]'s threads and joined in unit order:
//! the image is the same bytes however many threads emitted it. A cleanup
//! object is read or emitted once per build, by whichever unit requires it
//! first; any unit's emission of it is the same bytes.
use super::*;
use crate::store::Bare;
use hirsel_native_link::module_link::LinkMember;
use rustc_hash::FxHashMap;
use std::sync::{Mutex, OnceLock};

pub(super) type Member = Arc<LinkMember>;

/// A member handle carried between emission and linking. Newly emitted
/// members are staged as blobs. Retained links decode them once and keep the
/// checked pack ranges; cold links stream the blobs.
#[derive(Clone)]
pub(super) enum PlaceMember {
    Loaded(Member),
    Blob(Bare),
}

impl PlaceMember {
    pub(super) fn into_loaded(
        self,
        store: &Store,
        reads: &super::place_members::Reads,
    ) -> Result<Member, NativeStop> {
        match self {
            Self::Loaded(member) => Ok(member),
            Self::Blob(bare) => {
                let entry = store.get_blob(bare)?.ok_or_else(|| {
                    NativeStop::Module(format!("missing stored Place object {}", bare.address))
                })?;
                reads.decode_backed(entry).map_err(NativeStop::Module)
            }
        }
    }

    pub(super) fn as_loaded(&self) -> Option<&Member> {
        match self {
            Self::Loaded(member) => Some(member),
            Self::Blob(_) => None,
        }
    }
}

const SCHEMA: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Record {
    schema: u32,
    object: Bare,
    definitions: Vec<(ContentHash, Bare)>,
    anchored: Vec<(u32, u32)>,
}

#[derive(Clone)]
pub(super) struct Held {
    pub(super) member: PlaceMember,
    blob: Option<Bare>,
}

pub(super) struct Cleanups<'a> {
    pub(super) retain: bool,
    pub(super) prior: Option<&'a FxHashMap<(bool, ContentHash), Member>>,
    pub(super) store: &'a Store,
    pub(super) environment: ContentHash,
    pub(super) reads: &'a super::place_members::Reads,
    slots: Mutex<FxHashMap<(bool, ContentHash), Arc<OnceLock<Result<Held, String>>>>>,
}

impl<'a> Cleanups<'a> {
    pub(super) fn new(
        retain: bool,
        prior: Option<&'a FxHashMap<(bool, ContentHash), Member>>,
        store: &'a Store,
        environment: ContentHash,
        reads: &'a super::place_members::Reads,
    ) -> Self {
        Self {
            retain,
            prior,
            store,
            environment,
            reads,
            slots: Mutex::default(),
        }
    }

    fn slot(&self, key: (bool, ContentHash)) -> Arc<OnceLock<Result<Held, String>>> {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.entry(key).or_default().clone()
    }

    fn stored(
        &self,
        optimized: bool,
        identity: ContentHash,
        blob: Bare,
    ) -> Result<Option<Held>, NativeStop> {
        let slot = self.slot((optimized, identity));
        if let Some(held) = slot.get() {
            return held.clone().map(Some).map_err(NativeStop::Module);
        }
        let member = match self.prior.and_then(|p| p.get(&(optimized, identity))) {
            Some(member) => PlaceMember::Loaded(member.clone()),
            None => match self.store.get_blob(blob)? {
                Some(bytes) if self.retain => PlaceMember::Loaded(
                    self.reads
                        .decode_backed(bytes)
                        .map_err(NativeStop::Module)?,
                ),
                Some(bytes) => {
                    drop(bytes);
                    PlaceMember::Blob(blob)
                }
                None => return Ok(None),
            },
        };
        let held = Held {
            member,
            blob: Some(blob),
        };
        Ok(Some(
            slot.get_or_init(|| Ok(held))
                .clone()
                .map_err(NativeStop::Module)?,
        ))
    }

    fn require(
        &self,
        optimized: bool,
        identity: ContentHash,
        emit: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<Held, String> {
        let slot = self.slot((optimized, identity));
        slot.get_or_init(|| {
            let io = |e: io::Error| e.to_string();
            let key = crate::native::glue::cleanup_key(self.environment, optimized, identity);
            let stored = self.store.get_keyed_blob(key).map_err(io)?;
            let prior = self.prior.and_then(|p| p.get(&(optimized, identity)));
            Ok(match (prior, stored) {
                (Some(member), stored) => Held {
                    member: PlaceMember::Loaded(member.clone()),
                    blob: stored.map(|(bare, _)| bare),
                },
                (None, Some((bare, bytes))) => {
                    let member = if self.retain {
                        PlaceMember::Loaded(self.reads.decode_backed(bytes)?)
                    } else {
                        drop(bytes);
                        PlaceMember::Blob(bare)
                    };
                    Held {
                        member,
                        blob: Some(bare),
                    }
                }
                (None, None) => {
                    let bytes = emit()?;
                    let bare = self.store.put_keyed_blob(key, &bytes).map_err(io)?;
                    let member = PlaceMember::Blob(bare);
                    Held {
                        member,
                        blob: Some(bare),
                    }
                }
            })
        })
        .clone()
    }
}

pub(super) struct Required<'c, 'a> {
    cleanups: &'c Cleanups<'a>,
    optimized: bool,
    pub(super) definitions: BTreeMap<ContentHash, Held>,
}

impl<'c, 'a> Required<'c, 'a> {
    pub(super) fn new(cleanups: &'c Cleanups<'a>, optimized: bool) -> Self {
        Self {
            cleanups,
            optimized,
            definitions: BTreeMap::new(),
        }
    }
}

impl hirsel_core_ir::source::CleanupObjects for Required<'_, '_> {
    fn require(
        &mut self,
        identity: ContentHash,
        emit: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        let held = self.cleanups.require(self.optimized, identity, emit)?;
        self.definitions.insert(identity, held);
        Ok(())
    }
}

pub(super) struct Stored {
    pub(super) member: PlaceMember,
    pub(super) definitions: BTreeMap<ContentHash, Held>,
    pub(super) anchored: Vec<(u32, u32)>,
}

pub(super) fn read(
    cleanups: &Cleanups<'_>,
    key: ContentHash,
    optimized: bool,
) -> Result<Option<Stored>, NativeStop> {
    let store = cleanups.store;
    let Some(record) = store
        .get(key)?
        .and_then(|bytes| decode::<Record>(&bytes))
        .filter(|record| record.schema == SCHEMA)
    else {
        return Ok(None);
    };
    let Some(object) = store.get_blob(record.object)? else {
        return Ok(None);
    };
    let mut definitions = BTreeMap::new();
    for (identity, blob) in record.definitions {
        match cleanups.stored(optimized, identity, blob)? {
            Some(held) => definitions.insert(identity, held),
            None => return Ok(None),
        };
    }
    let member = if cleanups.retain {
        PlaceMember::Loaded(
            cleanups
                .reads
                .decode_backed(object)
                .map_err(NativeStop::Module)?,
        )
    } else {
        drop(object);
        PlaceMember::Blob(record.object)
    };
    Ok(Some(Stored {
        member,
        definitions,
        anchored: record.anchored,
    }))
}

/// Store an emitted unit under `key`, unless a cleanup it requires is held
/// only in the prior link (its bytes are not in hand). Returns the stored object
/// blob handle when written.
pub(super) fn write(
    store: &Store,
    key: ContentHash,
    object: &[u8],
    definitions: &BTreeMap<ContentHash, Held>,
    anchored: Vec<(u32, u32)>,
) -> io::Result<Option<Bare>> {
    let Some(definitions) = definitions
        .iter()
        .map(|(&identity, held)| Some((identity, held.blob?)))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    let object = store.put_blob(object)?;
    store.put_keyed(
        key,
        &encode(&Record {
            schema: SCHEMA,
            object,
            definitions,
            anchored,
        })?,
    )?;
    Ok(Some(object))
}
