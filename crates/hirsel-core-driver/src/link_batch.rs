//! Bounded in-memory object and debug caches shared across a many-test
//! `--link-only` batch so each unique object blob and debug record is read and
//! checksummed once rather than once per test.
use crate::store::Bare;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::source::NativeDebug;
use rustc_hash::FxHashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

const BLOB_BUDGET: usize = 256 << 20;
const DEBUG_BUDGET: usize = 128 << 20;
const INSTANCE_BUDGET: usize = 128 << 20;

static DEPTH: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct BlobCache {
    bytes: usize,
    entries: FxHashMap<(ContentHash, u64), crate::store::Entry>,
}

#[derive(Default)]
struct DebugCache {
    bytes: usize,
    entries: FxHashMap<(ContentHash, u64), Arc<NativeDebug>>,
}

#[derive(Default)]
struct InstanceCache {
    bytes: usize,
    entries: FxHashMap<ContentHash, Arc<crate::native_object::Instance>>,
}

static BLOBS: LazyLock<Mutex<BlobCache>> = LazyLock::new(Default::default);
static DEBUG: LazyLock<Mutex<DebugCache>> = LazyLock::new(Default::default);
static INSTANCES: LazyLock<Mutex<InstanceCache>> = LazyLock::new(Default::default);

struct Guard;

impl Guard {
    fn enter() -> Self {
        DEPTH.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if DEPTH.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(cache) = LazyLock::get(&BLOBS) {
                let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
                cache.entries.clear();
                cache.entries.shrink_to_fit();
                cache.bytes = 0;
            }
            if let Some(cache) = LazyLock::get(&DEBUG) {
                let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
                cache.entries.clear();
                cache.entries.shrink_to_fit();
                cache.bytes = 0;
            }
            if let Some(cache) = LazyLock::get(&INSTANCES) {
                let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
                cache.entries.clear();
                cache.entries.shrink_to_fit();
                cache.bytes = 0;
            }
        }
    }
}

fn debug_bytes(debug: &NativeDebug) -> usize {
    let items = debug.items.len() * 64;
    let sections = debug.sections.len() * 96;
    let sequences: usize = debug
        .sequences
        .iter()
        .map(|seq| 64 + seq.rows.len() * 32)
        .sum();
    let scopes = debug.scopes.len() * 64;
    128 + items + sections + sequences + scopes
}

pub(crate) fn active() -> bool {
    DEPTH.load(Ordering::Acquire) > 0
}

pub(crate) fn get_blob(bare: Bare) -> Option<crate::store::Entry> {
    if !active() {
        return None;
    }
    BLOBS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entries
        .get(&(bare.address, bare.check))
        .cloned()
}

pub(crate) fn insert_blob(bare: Bare, entry: crate::store::Entry) -> crate::store::Entry {
    if !active() {
        return entry;
    }
    let mut cache = BLOBS.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (bare.address, bare.check);
    if let Some(existing) = cache.entries.get(&key) {
        return existing.clone();
    }
    // Packed entries reference mapped pack files rather than private heap copies.
    let heap_bytes = match &entry {
        crate::store::Entry::Pending(bytes) => bytes.len(),
        crate::store::Entry::Packed(_) => 64,
    };
    if cache.bytes.saturating_add(heap_bytes) > BLOB_BUDGET {
        return entry;
    }
    cache.bytes += heap_bytes;
    cache.entries.insert(key, entry.clone());
    entry
}

pub(crate) fn get_debug(bare: Bare) -> Option<Arc<NativeDebug>> {
    if !active() {
        return None;
    }
    DEBUG
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entries
        .get(&(bare.address, bare.check))
        .cloned()
}

pub(crate) fn insert_debug(bare: Bare, debug: Arc<NativeDebug>) {
    if !active() {
        return;
    }
    let mut cache = DEBUG.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (bare.address, bare.check);
    if cache.entries.contains_key(&key) {
        return;
    }
    let size = debug_bytes(&debug);
    if cache.bytes.saturating_add(size) > DEBUG_BUDGET {
        return;
    }
    cache.bytes += size;
    cache.entries.insert(key, debug);
}

fn instance_bytes(record: &crate::native_object::Instance) -> usize {
    256 + record.children.len() * 96
        + record.slots.len() * 96
        + record.items.len() * 96
        + record.closures.len() * 128
        + record.definitions.len() * 64
}

pub(crate) fn get_instance(key: ContentHash) -> Option<Arc<crate::native_object::Instance>> {
    if !active() {
        return None;
    }
    INSTANCES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entries
        .get(&key)
        .cloned()
}

pub(crate) fn insert_instance(key: ContentHash, record: Arc<crate::native_object::Instance>) {
    if !active() {
        return;
    }
    let mut cache = INSTANCES.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.entries.contains_key(&key) {
        return;
    }
    let size = instance_bytes(&record);
    if cache.bytes.saturating_add(size) > INSTANCE_BUDGET {
        return;
    }
    cache.bytes += size;
    cache.entries.insert(key, record);
}

pub(crate) fn clear_instances() {
    if let Some(cache) = LazyLock::get(&INSTANCES) {
        let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.entries.clear();
        cache.entries.shrink_to_fit();
        cache.bytes = 0;
    }
}

/// Share exact link derivations (`REFERENCED`, `OBJECT_RECORDS`, `PACKS`) and
/// bounded checked object/debug blobs across a many-test `--link-only` batch,
/// clearing them when the batch returns without retaining frontend or
/// materialisation memos.
pub fn share_batch_links<T>(run: impl FnOnce() -> T) -> T {
    let _blobs = Guard::enter();
    crate::working_sets::retain_for_link_batch(run)
}

/// Release Cranelift compilation scratch, drop mapped pack resident pages and
/// clean pack page cache (keeping unlinked packs mapped for in-flight links),
/// and return free allocator pages before linking spawns the external link editor.
pub fn settle_for_link() {
    hirsel_cranelift::core::BatchEmitter::clear_thread_scratch();
    crate::code_store::release_resident_packs();
    crate::store::packs::settle::release_resident_packs();
    crate::working_sets::release_unused_pages();
}
