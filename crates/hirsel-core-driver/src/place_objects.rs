//! Place member objects across builds, and their emission on several threads.
//!
//! A unit's object is stored in the user's content store under its place-unit
//! key ([`super::place_members::Members::units`]), with the cleanup objects
//! it requires and the items its binding added, so a later build of any
//! process takes it without emitting. The content store's collector bounds
//! these records with everything else it holds (`store::collect`).
//!
//! Emission is a function of the key alone, so the misses of one build are
//! emitted on up to `hirsel_guard::jobs()` threads and joined in unit order:
//! the image is the same bytes however many threads emitted it. A cleanup
//! object is read or emitted once per build, by whichever unit requires it
//! first; any unit's emission of it is the same bytes.
use super::*;
use crate::store::Bare;
use hirsel_native_link::module_link::LinkMember;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub(super) type Member = Arc<LinkMember>;

const SCHEMA: u32 = 1;

/// A stored unit: its object, the cleanup objects it requires by identity,
/// and the items its binding added with their sites (`binding::Bound`).
#[derive(Serialize, Deserialize)]
struct Record {
    schema: u32,
    object: Bare,
    definitions: Vec<(ContentHash, Bare)>,
    anchored: Vec<(u32, u32)>,
}

/// A cleanup object in hand: its decoded member, and its blob when the
/// content store holds it.
#[derive(Clone)]
pub(super) struct Held {
    pub(super) member: Member,
    blob: Option<Bare>,
}

/// The cleanup objects of one build, each read or emitted once, by the first
/// unit that requires it.
pub(super) struct Cleanups<'a> {
    pub(super) prior: Option<&'a BTreeMap<(bool, ContentHash), Member>>,
    pub(super) store: &'a Store,
    pub(super) environment: ContentHash,
    pub(super) reads: &'a super::place_members::Reads,
    slots: Mutex<BTreeMap<(bool, ContentHash), Arc<OnceLock<Result<Held, String>>>>>,
}

impl<'a> Cleanups<'a> {
    pub(super) fn new(
        prior: Option<&'a BTreeMap<(bool, ContentHash), Member>>,
        store: &'a Store,
        environment: ContentHash,
        reads: &'a super::place_members::Reads,
    ) -> Self {
        Self {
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

    /// The cleanup `identity` a stored unit names by `blob`, or None when
    /// neither this build, the prior link nor the store has it.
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
            Some(member) => member.clone(),
            None => match self.store.get_blob(blob)? {
                Some(bytes) => self.reads.decode(&bytes).map_err(NativeStop::Module)?,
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

    /// The cleanup `identity` an emission requires: this build's, the
    /// prior link's, the store's, or `emit`'s, stored.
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
                    member: member.clone(),
                    blob: stored.map(|(bare, _)| bare),
                },
                (None, Some((bare, bytes))) => Held {
                    member: self.reads.decode(&bytes)?,
                    blob: Some(bare),
                },
                (None, None) => {
                    let bytes = emit()?;
                    let bare = self.store.put_keyed_blob(key, &bytes).map_err(io)?;
                    Held {
                        member: self.reads.decode(&bytes)?,
                        blob: Some(bare),
                    }
                }
            })
        })
        .clone()
    }
}

/// One emission's view of the build's cleanups: what it required.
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

/// A unit read from the store: its object, the cleanups it requires and its
/// binding's added items. None when the record, its object or any cleanup is
/// missing or fails its check.
pub(super) struct Stored {
    pub(super) member: Member,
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
    let member = cleanups.reads.decode(&object).map_err(NativeStop::Module)?;
    Ok(Some(Stored {
        member,
        definitions,
        anchored: record.anchored,
    }))
}

/// Store an emitted unit under `key`, unless a cleanup it requires is held
/// only in the prior link (its bytes are not in hand).
pub(super) fn write(
    store: &Store,
    key: ContentHash,
    object: &[u8],
    definitions: &BTreeMap<ContentHash, Held>,
    anchored: Vec<(u32, u32)>,
) -> io::Result<()> {
    let Some(definitions) = definitions
        .iter()
        .map(|(&identity, held)| Some((identity, held.blob?)))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(());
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
    )
}

/// `emit` over `tasks` on up to `hirsel_guard::jobs()` threads, its results
/// in task order. After a failure only earlier tasks still run, so the
/// failure returned is the first in task order, as one thread would find it.
pub(super) fn emit_all<T: Send, R: Send>(
    tasks: Vec<T>,
    emit: impl Fn(T) -> Result<R, NativeStop> + Sync,
) -> Result<Vec<R>, NativeStop> {
    let count = tasks.len();
    let threads = hirsel_guard::jobs().min(count);
    if threads <= 1 {
        return tasks.into_iter().map(emit).collect();
    }
    let tasks: Vec<Mutex<Option<T>>> = tasks.into_iter().map(|t| Mutex::new(Some(t))).collect();
    let results: Vec<Mutex<Option<Result<R, NativeStop>>>> =
        (0..count).map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let failed = AtomicUsize::new(usize::MAX);
    let work = || {
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= count || i > failed.load(Ordering::Acquire) {
                return;
            }
            let task = tasks[i]
                .lock()
                .unwrap()
                .take()
                .expect("each task runs once");
            let result = emit(task);
            if result.is_err() {
                failed.fetch_min(i, Ordering::AcqRel);
            }
            *results[i].lock().unwrap() = Some(result);
        }
    };
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                std::thread::Builder::new()
                    .name("hirsel-emit".into())
                    .spawn_scoped(scope, work)
            })
            .collect::<io::Result<_>>()?;
        for worker in workers {
            if let Err(panic) = worker.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Ok::<_, io::Error>(())
    })?;
    let mut out = Vec::with_capacity(count);
    for result in results {
        match result.into_inner().unwrap() {
            Some(Ok(r)) => out.push(r),
            Some(Err(stop)) => return Err(stop),
            None => unreachable!("every task before the first failure ran"),
        }
    }
    Ok(out)
}
