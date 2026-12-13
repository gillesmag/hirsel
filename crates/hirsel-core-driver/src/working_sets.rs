//! Exact derivations can be shared between resident working sets. Each set
//! owns the entries its last two requests used: after a request its older
//! entries and build-only materialisation caches are released, and under
//! memory pressure whole sets are released least recently used first before
//! shedding the remaining set's heavy build and frontend memo tiers. An entry
//! stays while any set owns it.
//!
//! The memory a server keeps is a share of the process's memory limit
//! ([`Budget`]): before and after a request it evicts other sets and sheds
//! oversized single-set tiers down to the retained share (keeping the active
//! set's bounded incremental link state), and during a request it relieves
//! memory whenever resident bytes pass the pressure share.
//!
//! A workspace session ([`share_workspace`]) runs its members' requests at
//! once and shares the exact derivations between them, each made once while
//! the session lasts; no member reads another's previous results.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    OneShot,
    Resident,
    Dev,
    Workspace,
    LinkBatch,
}

static MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(Mode::OneShot as u8);

pub fn serving() -> bool {
    MODE.load(Ordering::Relaxed) == Mode::Resident as u8
}

pub(crate) fn building_dev() -> bool {
    MODE.load(Ordering::Relaxed) == Mode::Dev as u8
}

pub(crate) fn retaining() -> bool {
    let mode = MODE.load(Ordering::Relaxed);
    mode == Mode::Resident as u8 || mode == Mode::Dev as u8
}

pub fn serve<T>(run: impl FnOnce() -> T) -> T {
    with_mode(Mode::Resident, run)
}

#[path = "working_sets/link_batch.rs"]
pub(crate) mod link_batch;
mod probe;
pub(crate) use probe::{probe, probing};

pub(crate) use link_batch::{
    get_blob as get_link_blob, get_debug as get_link_debug, insert_blob as insert_link_blob,
    insert_debug as insert_link_debug,
};

/// Run `run`, the requests of a workspace's members, sharing exact
/// derivations between them: a [`Memo`] remembers each until `run` returns,
/// and threads that ask for one being made wait for it. A [`WorkingMemo`]
/// remembers nothing, as outside a server.
pub fn share_workspace<T>(run: impl FnOnce() -> T) -> T {
    with_mode(Mode::Workspace, run)
}

/// Share exact link derivations (`REFERENCED`, `OBJECT_RECORDS`, `PACKS`) and
/// bounded checked object/debug blobs across a many-test `--link-only` batch,
/// clearing them when the batch returns without retaining frontend or
/// materialisation memos.
pub fn share_batch_links<T>(run: impl FnOnce() -> T) -> T {
    let previous = MODE.load(Ordering::Relaxed);
    let _blobs = link_batch::Guard::enter();
    if previous == Mode::OneShot as u8 {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                release_link_batch(&|_, _| true);
            }
        }
        let _clear = Clear;
        with_mode(Mode::LinkBatch, run)
    } else {
        run()
    }
}

fn workspace() -> bool {
    MODE.load(Ordering::Relaxed) == Mode::Workspace as u8
}

fn link_batch() -> bool {
    MODE.load(Ordering::Relaxed) == Mode::LinkBatch as u8
}

pub(crate) fn in_link_batch() -> bool {
    link_batch::active()
}

/// A dev worker's request, whose derivations stay for the next one. Its
/// drop releases what the set no longer uses and returns free pages: the
/// worker drops it after it answers, so its client never waits on either.
#[must_use]
pub struct DevRequest(u8);

impl DevRequest {
    pub fn begin() -> Self {
        sets().begin(Input::Dev);
        Self(MODE.swap(Mode::Dev as u8, Ordering::Relaxed))
    }
}

impl Drop for DevRequest {
    fn drop(&mut self) {
        MODE.store(self.0, Ordering::Relaxed);
        sets().settle();
        // No request reads a store pack now: the next one faults back what
        // it reads.
        settle_packs();
        release_unused_pages();
    }
}

/// Between requests, when no request is reading store packs: return every
/// mapped pack's resident pages, unmap unlinked packs, and drop clean pack
/// page cache.
pub fn settle_packs() {
    crate::code_store::settle_packs();
    crate::store::packs::settle::settle_packs();
}

/// The published recipe or emitted objects now own the assembly inputs. Do not
/// carry the frontend's instance bodies and type closures into emission,
/// linking, or idle retention. Keep the check, recipe and link state that the
/// next edit can reuse.
pub fn finish_materialisation() {
    release_materialisation();
    release_unused_pages();
}

pub(crate) fn release_materialisation() {
    if retaining() || workspace() {
        let (id, _) = current();
        release_tier(ShedTier::Materialisation, &|owner, _| owner == id);
    }
}

/// Release Cranelift compilation scratch, drop mapped pack resident pages and
/// clean pack page cache (keeping unlinked packs mapped for in-flight links),
/// and return free allocator pages before linking spawns the external link editor.
pub fn settle_for_link() {
    hirsel_cranelift::core::BatchEmitter::clear_thread_scratch();
    crate::code_store::release_resident_packs();
    crate::store::packs::settle::release_resident_packs();
    release_unused_pages();
}

fn with_mode<T>(mode: Mode, run: impl FnOnce() -> T) -> T {
    struct Restore(u8);
    impl Drop for Restore {
        fn drop(&mut self) {
            MODE.store(self.0, Ordering::Relaxed);
        }
    }
    let _restore = Restore(MODE.swap(mode as u8, Ordering::Relaxed));
    run()
}
use hirsel_core_ids::ContentHash;
use hirsel_core_resolve::{ModuleId, Resolution, SourceId};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct SetId(usize);

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// The serial number of the request being served.
static REQUEST: AtomicU64 = AtomicU64::new(0);

/// The set being served and its request's serial number.
fn current() -> (SetId, u64) {
    (
        SetId(ACTIVE.load(Ordering::Relaxed)),
        REQUEST.load(Ordering::Relaxed),
    )
}

/// The path identifies the work whose state can be evicted together. It
/// never substitutes for a memo key or validates a previous result.
#[derive(PartialEq, Eq)]
pub enum Input {
    /// The dev compiler child belongs to one supervisor and one package.
    Dev,
    Package(PathBuf, Option<String>),
    Manifest(PathBuf, Option<String>),
    Recipe(String),
}

impl Input {
    pub fn absolute(self, cwd: &Path) -> Self {
        let absolute = |path: PathBuf| {
            let path = cwd.join(path);
            path.canonicalize().unwrap_or(path)
        };
        match self {
            Self::Package(path, entry) => Self::Package(absolute(path), entry),
            Self::Manifest(path, entry) => Self::Manifest(absolute(path), entry),
            Self::Dev | Self::Recipe(_) => self,
        }
    }
}

struct Set {
    id: SetId,
    input: Input,
    /// The serial number of the set's request before its latest one.
    previous: u64,
    latest: u64,
}

#[derive(Default)]
pub struct WorkingSets {
    age: VecDeque<Set>,
    next: usize,
    requests: u64,
}

/// The server's working sets, which a request's pressure checks also evict.
static SETS: Mutex<WorkingSets> = Mutex::new(WorkingSets::new());

/// The server's working sets, between requests.
pub fn sets() -> MutexGuard<'static, WorkingSets> {
    SETS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How much of the process's memory limit a server keeps, in resident bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Budget {
    pub idle_exit: std::time::Duration,
    pub collect_after: std::time::Duration,
    pub remembered_links: u64,
    /// What the sets beside the one being served may bring the server to,
    /// before a request and after it.
    pub retain: u64,
    /// Past this during a request, the sets beside the request's are evicted.
    pub pressure: u64,
}

/// Forget the least recently used links until the saved object and image bytes fit.
pub fn trim_links(allowance: u64) {
    let Some(entries) = LazyLock::get(&crate::resident_link::RESIDENT.0.entries) else {
        return;
    };
    let mut entries = entries.lock().unwrap();
    let mut total = 0u128;
    let mut links = Vec::with_capacity(entries.len());
    for (&key, entry) in entries.iter() {
        let bytes = entry.value.lock().unwrap().retained_bytes();
        total += bytes;
        let last_use = entry
            .owners
            .iter()
            .map(|(_, request)| *request)
            .max()
            .unwrap();
        links.push((last_use, key, bytes));
    }
    if total > u128::from(allowance) {
        links.sort_unstable_by_key(|&(last_use, _, _)| last_use);
        for (_, key, bytes) in links {
            entries.remove(&key);
            total -= bytes;
            if total <= u128::from(allowance) {
                break;
            }
        }
    }
}

/// The pressure line of the requests being served; none outside a server.
static PRESSURE: AtomicU64 = AtomicU64::new(u64::MAX);

/// Serve requests under `pressure` ([`Budget::pressure`]).
pub fn serve_under(pressure: u64) {
    PRESSURE.store(pressure, Ordering::Relaxed);
}

/// During a request: evict the sets beside the request's once resident
/// memory passes the pressure line, and if the single active set alone
/// exceeds it, shed its pure build/materialisation memo tiers. Every 64th
/// new entry looks, holding no memo's lock; a look that finds the sets busy
/// (another worker evicting) leaves them to it.
fn relieve() {
    if probing() {
        return;
    }
    static NEW: AtomicU32 = AtomicU32::new(0);
    if NEW.fetch_add(1, Ordering::Relaxed) % 64 != 0 {
        return;
    }
    let pressure = PRESSURE.load(Ordering::Relaxed);
    if pressure == u64::MAX {
        return;
    }
    let Ok(mut sets) = SETS.try_lock() else {
        return;
    };
    sets.fit_pressure(pressure);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShedTier {
    /// Decoded IR bodies and interned type closures (`MATERIALISED`, `TYPE_CLOSURES`).
    Materialisation,
    /// Heavy build/object/image/debug caches rebuilt on demand from the store.
    HeavyBuild,
    /// Frontend parse/resolve/recipe/pack caches; `RESIDENT` incremental link
    /// stays bounded separately by [`trim_links`].
    FrontendAndRecipes,
}

impl WorkingSets {
    const fn new() -> Self {
        Self {
            age: VecDeque::new(),
            next: 0,
            requests: 0,
        }
    }

    fn touch(&mut self, input: Input) -> SetId {
        self.requests += 1;
        let mut set = match self.age.iter().position(|set| set.input == input) {
            Some(index) => self.age.remove(index).unwrap(),
            None => {
                self.next += 1;
                Set {
                    id: SetId(self.next),
                    input,
                    previous: 0,
                    latest: 0,
                }
            }
        };
        set.previous = set.latest;
        set.latest = self.requests;
        let id = set.id;
        self.age.push_back(set);
        id
    }

    pub fn begin(&mut self, input: Input) {
        ACTIVE.store(self.touch(input).0, Ordering::Relaxed);
        REQUEST.store(self.requests, Ordering::Relaxed);
    }

    /// After the served set's request: release build-only materialisation
    /// caches (`MATERIALISED`, `TYPE_CLOSURES`) and what the set last used
    /// before its previous request, the derivations of inputs it no longer has.
    pub fn settle(&mut self) {
        let (id, _) = current();
        release_tier(ShedTier::Materialisation, &|owner, _| owner == id);
        if let Some(set) = self.age.iter().find(|set| set.id == id) {
            let before = set.previous;
            release(&|owner, request| owner == id && request < before);
        }
    }

    /// When a resident server goes idle past `collect_after`: drop build-only
    /// materialisation and heavy build/object/image/debug memos across all
    /// sets while keeping lightweight frontend/recipe/link state for the next edit.
    pub fn shed_idle(&mut self) {
        release_tier(ShedTier::Materialisation, &|_, _| true);
        release_tier(ShedTier::HeavyBuild, &|_, _| true);
    }

    /// Release every set, as after a request that panicked: what it was
    /// deriving may be half made.
    pub fn forget(&mut self) {
        self.age.clear();
        release(&|_, _| true);
    }

    /// Evict the least recently used sets while over budget, leaving at most
    /// the set being served or just served.
    fn trim(&mut self, mut over_budget: impl FnMut() -> bool, mut evict: impl FnMut(SetId)) {
        while self.age.len() > 1 && over_budget() {
            evict(self.age.pop_front().unwrap().id);
        }
    }

    /// Evict other sets first, then shed the single remaining set's memos in
    /// `tiers` order while `over_budget()` remains true. The set entry and its
    /// separately bounded incremental link (`RESIDENT`) stay so the next
    /// request can still patch incrementally.
    fn trim_with_tiers(
        &mut self,
        mut over_budget: impl FnMut() -> bool,
        mut evict: impl FnMut(SetId),
        mut shed_tier: impl FnMut(SetId, ShedTier),
        tiers: &[ShedTier],
    ) {
        self.trim(&mut over_budget, &mut evict);
        if let Some(sole) = self.age.front().map(|set| set.id) {
            for &tier in tiers {
                if !over_budget() {
                    break;
                }
                shed_tier(sole, tier);
            }
        }
    }

    /// Evict other sets until the resident memory fits `max_memory`; if the
    /// sole remaining set alone still exceeds `max_memory`, shed its memo
    /// tiers from heaviest build caches down to frontend/recipe caches so a
    /// single oversized set cannot stay pinned past its budget.
    pub fn fit(&mut self, max_memory: u64) {
        self.fit_tiers(
            max_memory,
            &[
                ShedTier::Materialisation,
                ShedTier::HeavyBuild,
                ShedTier::FrontendAndRecipes,
            ],
        );
    }

    /// Mid-request pressure relief: evict other sets first, then shed only
    /// pure build/materialisation memo tiers of the active set without
    /// dropping in-flight working memos or open pack handles.
    fn fit_pressure(&mut self, max_memory: u64) {
        self.fit_tiers(
            max_memory,
            &[ShedTier::Materialisation, ShedTier::HeavyBuild],
        );
    }

    fn fit_tiers(&mut self, max_memory: u64, tiers: &[ShedTier]) {
        if self.age.is_empty() || hirsel_host_tools::resident_bytes() <= max_memory {
            return;
        }
        release_unused_pages();
        self.trim_with_tiers(
            || hirsel_host_tools::resident_bytes() > max_memory,
            |id| {
                release(&|owner, _| owner == id);
                release_unused_pages();
            },
            |id, tier| {
                release_tier(tier, &|owner, _| owner == id);
                release_unused_pages();
            },
            tiers,
        );
    }
}

#[path = "working_sets/allocator.rs"]
mod allocator;
pub use allocator::{configure_allocator, release_unused_pages};

struct Value<V> {
    value: V,
    /// Each set that used it, with the request that last did.
    owners: Vec<(SetId, u64)>,
}

impl<V> Value<V> {
    fn new(value: V, (owner, request): (SetId, u64)) -> Self {
        Self {
            value,
            owners: vec![(owner, request)],
        }
    }

    fn touch(&mut self, (id, request): (SetId, u64)) {
        match self.owners.iter_mut().find(|(owner, _)| *owner == id) {
            Some(owner) => owner.1 = request,
            None => self.owners.push((id, request)),
        }
    }

    /// Drop the ownerships `drop` names; false when none remains.
    fn release(&mut self, drop: &dyn Fn(SetId, u64) -> bool) -> bool {
        self.owners
            .retain(|&(owner, request)| !drop(owner, request));
        !self.owners.is_empty()
    }
}

/// A pure derivation, keyed by every input it reads. Outside a server or a
/// workspace session it remembers nothing.
pub(crate) struct Memo<K, V> {
    /// The most entries it keeps: past it, the least recently used keys go.
    cap: usize,
    keep_in_dev: bool,
    keep_in_link_batch: bool,
    entries: LazyLock<Mutex<HashMap<K, Value<V>>>>,
    /// The keys whose values a thread is making, which [`Memo::get_or`]
    /// waits for rather than making them again.
    making: LazyLock<(Mutex<std::collections::HashSet<K>>, std::sync::Condvar)>,
}

impl<K: std::hash::Hash + Eq + Clone, V: Clone> Memo<K, V> {
    pub(crate) const fn new() -> Self {
        Self {
            cap: usize::MAX,
            keep_in_dev: false,
            keep_in_link_batch: false,
            entries: LazyLock::new(Default::default),
            making: LazyLock::new(Default::default),
        }
    }

    pub(crate) const fn for_dev() -> Self {
        Self {
            cap: usize::MAX,
            keep_in_dev: true,
            keep_in_link_batch: false,
            entries: LazyLock::new(Default::default),
            making: LazyLock::new(Default::default),
        }
    }

    pub(crate) const fn for_link_batch() -> Self {
        Self {
            cap: usize::MAX,
            keep_in_dev: false,
            keep_in_link_batch: true,
            entries: LazyLock::new(Default::default),
            making: LazyLock::new(Default::default),
        }
    }

    pub(crate) const fn for_dev_and_link_batch() -> Self {
        Self {
            cap: usize::MAX,
            keep_in_dev: true,
            keep_in_link_batch: true,
            entries: LazyLock::new(Default::default),
            making: LazyLock::new(Default::default),
        }
    }

    /// The same memo keeping at most `entries` entries.
    pub(crate) const fn capped(mut self, entries: usize) -> Self {
        self.cap = entries;
        self
    }

    /// Each value it remembers.
    pub(crate) fn each(&self, mut visit: impl FnMut(&V)) {
        if let Some(entries) = LazyLock::get(&self.entries) {
            for entry in entries.lock().unwrap().values() {
                visit(&entry.value);
            }
        }
    }

    fn retaining(&self) -> bool {
        serving()
            || workspace()
            || (self.keep_in_dev && retaining())
            || (self.keep_in_link_batch && link_batch())
    }

    fn remembered(&self, key: &K, owner: (SetId, u64)) -> Option<V> {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.get_mut(key)?;
        entry.touch(owner);
        Some(entry.value.clone())
    }

    /// The value under `key`, made by `make` unless remembered. A None key
    /// is a derivation this memo does not key. While another thread makes
    /// the value under `key`, this one waits for it, and makes it itself
    /// only if that thread failed.
    pub(crate) fn get_or<E>(
        &self,
        key: Option<K>,
        make: impl FnOnce() -> Result<V, E>,
    ) -> Result<V, E> {
        let Some(key) = key.filter(|_| self.retaining()) else {
            return make();
        };
        let owner = current();
        if let Some(value) = self.remembered(&key, owner) {
            return Ok(value);
        }
        let (making, made) = &*self.making;
        let mut keys = making.lock().unwrap();
        loop {
            // A maker remembers its value before it gives up its key.
            if let Some(value) = self.remembered(&key, owner) {
                return Ok(value);
            }
            if keys.insert(key.clone()) {
                break;
            }
            keys = made.wait(keys).unwrap();
        }
        drop(keys);
        struct Making<'a, K: std::hash::Hash + Eq> {
            key: &'a K,
            making: &'a (Mutex<std::collections::HashSet<K>>, std::sync::Condvar),
        }
        impl<K: std::hash::Hash + Eq> Drop for Making<'_, K> {
            fn drop(&mut self) {
                let (making, made) = self.making;
                making
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(self.key);
                made.notify_all();
            }
        }
        let _making = Making {
            key: &key,
            making: &self.making,
        };
        let value = make()?;
        self.remember(key.clone(), value.clone(), owner);
        relieve();
        Ok(value)
    }

    pub(crate) fn get(&self, key: &K) -> Option<V> {
        if !self.retaining() {
            return None;
        }
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.get_mut(key)?;
        entry.touch(current());
        Some(entry.value.clone())
    }

    pub(crate) fn insert(&self, key: K, value: V) {
        if self.retaining() {
            self.remember(key, value, current());
            relieve();
        }
    }

    fn remember(&self, key: K, value: V, owner: (SetId, u64)) {
        use std::collections::hash_map::Entry;
        let mut entries = self.entries.lock().unwrap();
        match entries.entry(key) {
            Entry::Occupied(mut entry) => {
                let entry = entry.get_mut();
                if !probing() {
                    entry.value = value;
                }
                entry.touch(owner);
            }
            Entry::Vacant(entry) => {
                entry.insert(Value::new(value, owner));
                if !probing() {
                    fit_cap(&mut entries, self.cap);
                }
            }
        }
    }

    fn release(&self, drop: &dyn Fn(SetId, u64) -> bool) {
        let Some(entries) = LazyLock::get(&self.entries) else {
            return;
        };
        let mut entries = entries.lock().unwrap();
        let before = entries.len();
        entries.retain(|_, entry| entry.release(drop));
        if entries.len() < before {
            entries.shrink_to_fit();
        }
    }
}

/// Past `cap` entries, forget the least recently used keys until `cap` remain.
/// The entry just used is the most recently used, so it stays.
fn fit_cap<K: std::hash::Hash + Eq + Clone, V>(entries: &mut HashMap<K, Value<V>>, cap: usize) {
    if entries.len() <= cap {
        return;
    }
    let last_use = |value: &Value<V>| value.owners.iter().map(|(_, request)| *request).max();
    let mut by_use = entries
        .iter()
        .map(|(key, value)| (last_use(value), key.clone()))
        .collect::<Vec<_>>();
    let over = entries.len() - cap;
    by_use.select_nth_unstable_by_key(over - 1, |(used, _)| *used);
    for (_, key) in by_use.into_iter().take(over) {
        entries.remove(&key);
    }
}

pub(crate) use hirsel_code_admission::{GENERATION_ROWS, cap_rows};

/// A separate previous result for each set, with the supplied keys intact.
/// A workspace session's members are one set, so it remembers nothing there.
pub(crate) struct WorkingMemo<K, V>(Memo<(SetId, K), V>);

impl<K: std::hash::Hash + Eq + Clone, V: Clone> WorkingMemo<K, V> {
    pub(crate) const fn new() -> Self {
        Self(Memo::new())
    }

    pub(crate) const fn for_dev() -> Self {
        Self(Memo::for_dev())
    }

    /// A dev memo keeping at most `entries` entries over all sets.
    pub(crate) const fn for_dev_capped(entries: usize) -> Self {
        Self(Memo::for_dev().capped(entries))
    }

    pub(crate) fn get_or<E>(
        &self,
        key: Option<K>,
        make: impl FnOnce() -> Result<V, E>,
    ) -> Result<V, E> {
        let key = key.filter(|_| !workspace());
        self.0.get_or(key.map(|key| (current().0, key)), make)
    }
}

impl<T: Default> WorkingMemo<(), Arc<Mutex<T>>> {
    pub(crate) fn previous(&self) -> Option<Arc<Mutex<T>>> {
        if workspace() {
            return None;
        }
        self.0.get(&(current().0, ()))
    }

    pub(crate) fn previous_or_default(&self) -> Arc<Mutex<T>> {
        self.get_or(Some(()), || {
            Ok::<_, std::convert::Infallible>(Arc::default())
        })
        .unwrap()
    }
}

/// Materialised instances, by identity, definition record and target.
pub(crate) static MATERIALISED: Memo<
    (
        hirsel_core_ir::Identity,
        Option<hirsel_core_ids::ContentHash>,
        hirsel_core_layout::BuildTarget,
    ),
    crate::instances::Materialised,
> = Memo::for_dev();

// Intern child closures before MATERIALISED takes a reference to the children.
// Once the memo owns them the request's walk can no longer compact them in place.
static TYPE_CLOSURES: Memo<ContentHash, Arc<hirsel_core_ir::Closure>> = Memo::for_dev();

pub(crate) fn share_retained_closures(closures: &mut [Arc<hirsel_core_ir::Closure>]) {
    if !(retaining() || workspace()) {
        return;
    }
    for closure in closures {
        let held = TYPE_CLOSURES
            .get_or(Some(closure.hash), || {
                Ok::<_, std::convert::Infallible>(Arc::clone(closure))
            })
            .unwrap();
        // Presentation hints are outside the type hash.
        if Arc::ptr_eq(&held, closure) || *held == **closure {
            *closure = held;
        }
    }
}

/// The last accepted recipe header walk for an entry and its check inputs.
pub(crate) static RECIPE_REACH: WorkingMemo<
    ContentHash,
    Arc<Mutex<Option<crate::reachability::RecipeGraph>>>,
> = WorkingMemo::for_dev();

/// The last accepted offline Replay adapter instance walk, keyed by check
/// inputs, adapter identity, instance limit and target.
pub(crate) static REPLAY_WALKS: WorkingMemo<
    ContentHash,
    Arc<Mutex<Option<Arc<crate::instances::RecipeWalk>>>>,
> = WorkingMemo::for_dev_capped(RELEASE_TABLES_CAP);

/// Package images composed over a toolchain image, keyed by the identities
/// and store roots of both, so a resident compiler decodes each image body
/// once rather than once per request.
pub(crate) static COMPOSED_IMAGES: Memo<ContentHash, Arc<crate::image::CoreImage>> =
    Memo::for_dev();

/// Release pack chunks a resident compiler encoded, keyed by the digest of
/// their members' body and annex references.
pub(crate) static PUBLISHED_PACKS: Memo<ContentHash, hirsel_core_ir::release_recipe::ObjectRef> =
    Memo::for_dev();

pub(crate) static CHUNK_RANGES: WorkingMemo<
    (),
    Arc<Mutex<crate::code_admission::packed::ChunkRanges>>,
> = WorkingMemo::for_dev();

/// The release units and address plan of an entry's last local build, by
/// its unit index key. Each holds one closure: a build replaces its rows.
pub(crate) static RELEASE_TABLES: WorkingMemo<
    ContentHash,
    Arc<Mutex<crate::native::recipe_groups::ReleaseTable>>,
> = WorkingMemo::for_dev_capped(RELEASE_TABLES_CAP);

/// Release tables kept: one per entry and target a worker builds.
const RELEASE_TABLES_CAP: usize = 16;

/// Source texts whose hash and layout digest a worker keeps.
const SOURCE_TEXTS_CAP: usize = 4096;

/// Prepared library indexes kept: an installation registers one per image
/// a target ships.
const PREPARED_COVERAGE_CAP: usize = 8;

/// What names one installed prepared library index as a publication reads it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct PreparedKey {
    pub(crate) root: PathBuf,
    pub(crate) compiler: ContentHash,
    pub(crate) target: String,
    pub(crate) record: ContentHash,
    pub(crate) image: Option<ContentHash>,
    pub(crate) file: crate::store::hpack::verified::FileId,
}

/// The installed prepared libraries a publication's coverage reads, checked
/// once per version of each index file.
pub(crate) static PREPARED_COVERAGE: Memo<
    PreparedKey,
    Arc<crate::installation::prepared::PreparedObjects>,
> = Memo::for_dev().capped(PREPARED_COVERAGE_CAP);

/// The site items each link input references, by the input's content key.
pub(crate) static REFERENCED: Memo<
    (hirsel_core_ids::ContentHash, u64),
    crate::native_entry::Referenced,
> = Memo::for_link_batch();

/// The source map and optional runtime entry points a link's inputs reference,
/// by the map's key and the digest of what each input
/// references.
pub(crate) static RUNTIME_SOURCES: Memo<
    (
        hirsel_core_ids::ContentHash,
        Vec<hirsel_core_ids::ContentHash>,
    ),
    (
        Arc<hirsel_core_ir::source::SourceMap>,
        crate::native_entry::RuntimeUses,
    ),
> = Memo::new();

/// Where each location of a shared product's debug rows lands in a source
/// map (`native_debug::side`), by the map's key and the rows' address; the
/// entry holds the rows, so that address names them while it is remembered.
pub(crate) static DEBUG_POSITIONS: Memo<
    (ContentHash, usize),
    (
        Arc<hirsel_core_ir::source::NativeDebug>,
        crate::native_debug::positions::Locations,
    ),
> = Memo::new();

/// Each stored object record's key-determined parts, by its key alone: a
/// key determines its object whichever store holds it.
/// Only deterministic results: checker, retained code and defining policy agree.
pub(crate) static CONSTANTS: Memo<ContentHash, crate::comptime::Run> = Memo::new();
pub(crate) static OBJECT_RECORDS: Memo<ContentHash, crate::native_object::Shared> =
    Memo::for_link_batch();

#[derive(Clone)]
struct SourceHash {
    bytes: bytes::Bytes,
    hash: ContentHash,
}

static SOURCE_HASHES: Memo<PathBuf, SourceHash> = Memo::for_dev().capped(SOURCE_TEXTS_CAP);

/// Hash a captured file once per content change. The path selects the
/// previous capture; an exact byte comparison confirms the hit.
pub(crate) fn source_hash(path: &Path, bytes: &bytes::Bytes) -> ContentHash {
    if !retaining() {
        return ContentHash::of_bytes(bytes);
    }
    let owner = current();
    let mut entries = SOURCE_HASHES.entries.lock().unwrap();
    if let Some(prior) = entries.get_mut(path)
        && prior.value.bytes == *bytes
    {
        prior.touch(owner);
        return prior.value.hash;
    }
    let hash = ContentHash::of_bytes(bytes);
    if probing() {
        return hash;
    }
    entries.insert(
        path.to_owned(),
        Value::new(
            SourceHash {
                bytes: bytes.clone(),
                hash,
            },
            owner,
        ),
    );
    fit_cap(&mut entries, SOURCE_HASHES.cap);
    hash
}

/// Each Source-mode text's dev `Unchanged` layout, by the text's digest.
pub(crate) static SOURCE_LAYOUTS: Memo<ContentHash, ContentHash> =
    Memo::for_dev().capped(SOURCE_TEXTS_CAP);

static PARSED: Memo<ContentHash, Arc<Mutex<crate::parse_cache::LocalParse>>> = Memo::new();

pub(crate) fn parsed_file(key: &ContentHash) -> Option<Arc<Mutex<crate::parse_cache::LocalParse>>> {
    PARSED.get(key)
}

pub(crate) fn remember_parsed(key: ContentHash, parsed: crate::parse_cache::LocalParse) {
    PARSED.insert(key, Arc::new(Mutex::new(parsed)));
}

/// File syntax plus its occurrence, the whole request's index shape and
/// final symbol assignments. Diagnostics with cross-file sites are rebuilt
/// against the current index.
pub(crate) static RESOLVED: Memo<
    (ContentHash, ContentHash, ContentHash, ModuleId, SourceId),
    Vec<Arc<Resolution>>,
> = Memo::for_dev();

fn release_link_batch(drop: &dyn Fn(SetId, u64) -> bool) {
    REFERENCED.release(drop);
    OBJECT_RECORDS.release(drop);
    crate::code_store::PACKS.release(drop);
}

fn release_tier(tier: ShedTier, drop: &dyn Fn(SetId, u64) -> bool) {
    match tier {
        ShedTier::Materialisation => {
            MATERIALISED.release(drop);
            TYPE_CLOSURES.release(drop);
        }
        ShedTier::HeavyBuild => {
            COMPOSED_IMAGES.release(drop);
            OBJECT_RECORDS.release(drop);
            DEBUG_POSITIONS.release(drop);
            RUNTIME_SOURCES.release(drop);
            REFERENCED.release(drop);
            PREPARED_COVERAGE.release(drop);
        }
        ShedTier::FrontendAndRecipes => {
            RECIPE_REACH.0.release(drop);
            REPLAY_WALKS.0.release(drop);
            RELEASE_TABLES.0.release(drop);
            PUBLISHED_PACKS.release(drop);
            CHUNK_RANGES.0.release(drop);
            CONSTANTS.release(drop);
            SOURCE_HASHES.release(drop);
            SOURCE_LAYOUTS.release(drop);
            PARSED.release(drop);
            RESOLVED.release(drop);
            crate::code_store::PACKS.release(drop);
            crate::code_store::DURABLE_FRESH.0.release(drop);
            crate::source_delta::STATE.0.release(drop);
        }
    }
}

/// Drop, from every memo, the ownerships `drop` names.
fn release(drop: &dyn Fn(SetId, u64) -> bool) {
    release_tier(ShedTier::Materialisation, drop);
    release_tier(ShedTier::HeavyBuild, drop);
    release_tier(ShedTier::FrontendAndRecipes, drop);
    crate::resident_link::RESIDENT.0.release(drop);
}

#[cfg(test)]
#[path = "working_sets/tests.rs"]
mod tests;
