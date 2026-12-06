//! Bounded in-memory object and debug caches shared across a many-test
//! `--link-only` batch so each unique object blob and debug record is read and
//! checksummed once rather than once per test.
use crate::store::Bare;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::source::NativeDebug;
use rustc_hash::FxHashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

/// Maximum object bytes held across a `--link-only` batch.
const BLOB_BUDGET: usize = 256 << 20;
/// Maximum estimated decoded `NativeDebug` bytes held across a `--link-only` batch.
const DEBUG_BUDGET: usize = 128 << 20;
/// Maximum estimated decoded Cranelift `Instance` record bytes held across a `--link-only` batch.
const INSTANCE_BUDGET: usize = 128 << 20;

static DEPTH: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct BlobCache {
    bytes: usize,
    entries: FxHashMap<(ContentHash, u64), Arc<[u8]>>,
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

pub(super) struct Guard;

impl Guard {
    pub(super) fn enter() -> Self {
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

pub(super) fn active() -> bool {
    DEPTH.load(Ordering::Acquire) > 0
}

pub(crate) fn get_blob(bare: Bare) -> Option<Arc<[u8]>> {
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

pub(crate) fn insert_blob(bare: Bare, bytes: &[u8]) -> Option<Arc<[u8]>> {
    if !active() {
        return None;
    }
    let mut cache = BLOBS.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (bare.address, bare.check);
    if let Some(existing) = cache.entries.get(&key) {
        return Some(Arc::clone(existing));
    }
    if cache.bytes.saturating_add(bytes.len()) > BLOB_BUDGET {
        return None;
    }
    let shared: Arc<[u8]> = Arc::from(bytes);
    cache.bytes += shared.len();
    cache.entries.insert(key, Arc::clone(&shared));
    Some(shared)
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
