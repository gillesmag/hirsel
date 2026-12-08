//! Each serial custodian owns fixed-slot slabs shared by its payers.
//! Small slots store their payer before the ABI prefix. Dedicated mappings store it in the descriptor.
//!
//! Only the custodian changes open free lists. Foreign workers publish
//! returned slots, and an outstanding slot pins its page until collection.
mod dedicated;
pub mod executing;
mod idle;
mod page;
pub mod release;
pub use idle::{has_retaining, purge};
use release::{extend, list, release_local, trim_page};
mod custody;
pub mod returns;
use crate::extent as slabs;

use crate::block::own_prefix;
use crate::funding::Payer;
use crate::returns::{Inbox, Queue};
use crate::size_class::{Class, SLAB_BINS};
use dedicated::DedicatedCache;
use hirsel_core_layout::abi_layout;
use std::cell::{Cell, UnsafeCell};
use std::collections::HashMap;
use std::mem::MaybeUninit;
use std::num::NonZeroUsize;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(feature = "unit-check")]
pub fn before_foreign_return(pause: impl FnOnce() + 'static) {
    returns::BEFORE_PUBLISH.replace(Some(Box::new(pause)));
}

use crate::heap::SLAB;
const _: () = assert!(size_of::<Payer>() == size_of::<*mut crate::limit::LimitRecord>());
const NATIVE_KINDS: usize = abi_layout::NATIVE_PRIVATE_BYTES as usize + 1;
// A reused reservation may coexist with other warm extents from its growth sequence.
const DEDICATED_REUSE_MARGIN: usize = 4 << 20;
// A block of another stride reuses a resident extent of at most this many
// times its size, so live slack that only `free` returns stays bounded.
const DEDICATED_REUSE_WASTE: usize = 4;
/// How long a worker waits with nothing to run before it releases retained pages.
pub const RELEASE_DELAY_MS: i32 = 100;

// Heaps with retained pages, so an idle worker can release them.
// A heap is listed at most once (`PageCache::listed`).
static RETAINING: Mutex<Vec<Arc<Heap>>> = Mutex::new(Vec::new());
static RETAINING_HEAPS: AtomicUsize = AtomicUsize::new(0);

type PagePointer = NonNull<Page>;

struct IndexedPage(PagePointer);

// SAFETY: the index only publishes addresses. Live slots or the owning heap
// keep each descriptor alive. The index does not access page state.
unsafe impl Send for IndexedPage {}

// Mimalloc's arena metadata is indexed by slice. Dedicated mappings have no
// common arena, so route them by slice address through independent shards.
type DedicatedIndex = HashMap<usize, IndexedPage, foldhash::fast::FixedState>;

fn dedicated_index(payload: NonNull<u8>) -> &'static Mutex<Option<DedicatedIndex>> {
    static SHARDS: [Mutex<Option<DedicatedIndex>>; 64] = [const { Mutex::new(None) }; 64];
    let slice = payload.addr().get() / SLAB;
    &SHARDS[(slice ^ (slice >> 6) ^ (slice >> 12)) % SHARDS.len()]
}

/// Inspect an indexed backing while the index keeps its descriptor alive.
pub(crate) fn visit_backing<T>(
    addr: usize,
    visit: impl FnOnce(&Backing) -> Option<T>,
) -> Option<T> {
    let pointer = NonNull::new(ptr::without_provenance_mut(addr))?;
    if !addr.is_multiple_of(SLAB) {
        return None;
    }
    let index = dedicated_index(pointer)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let page = index.as_ref()?.get(&addr)?.0;
    // SAFETY: destruction removes this entry under the same lock.
    visit(&unsafe { page.as_ref() }.backing)
}

/// Whether `payload` starts a dedicated mapping's block: a private anonymous
/// mapping that this heap made with `mmap` and owns whole.
pub fn is_dedicated(payload: NonNull<u8>) -> bool {
    payload.addr().get() & (SLAB - 1) == 0
        && dedicated_index(payload)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|index| index.contains_key(&payload.addr().get()))
}

#[cold]
#[expect(clippy::expect_used, reason = "a dedicated payload is indexed")]
fn dedicated_page(payload: NonNull<u8>) -> PagePointer {
    dedicated_index(payload)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(|index| index.get(&payload.addr().get()))
        .expect("no entry found for key")
        .0
}

pub struct Page {
    heap: Arc<Heap>,
    returned: Inbox<Page>,
    backing: Backing,
    dedicated_payer: UnsafeCell<MaybeUninit<Payer>>,
    payer_delta: UnsafeCell<usize>,
    class: UnsafeCell<Class>,
    slots: std::cell::UnsafeCell<Slots>,
    // Survives class changes: it describes the mapping's resident pages.
    spread: std::cell::UnsafeCell<Spread>,
}

#[derive(Default)]
struct Spread {
    /// Bytes from the header that may be resident.
    touched: u32,
    /// `touched` reaches a third native page.
    spread: bool,
    /// Index on the heap's trim list, if listed.
    listed: Option<NonZeroUsize>,
}

use crate::host::page_backing::Backing;

/// A slab page's slots below `bump` are live, on the free list, or lost:
/// a lost slot overlaps a native page in `discarded`, which a trim returned
/// while no live slot overlapped it. Lost slots rejoin the free list once
/// the frontier reaches `limit`.
/// A release that leaves `watch` or fewer live slots takes the slow path,
/// where a spread page is trimmed or listed for trimming.
struct Slots {
    first: NonNull<u8>,
    limit: usize,
    bump: usize,
    live: usize,
    free: *mut u8,
    discarded: u16,
    watch: usize,
    #[cfg(feature = "memcheck")]
    checked_bytes: usize,
    /// Whether this page is first in its class's current list.
    head: bool,
    previous: Option<PagePointer>,
    next: Option<PagePointer>,
}

impl Page {
    // SAFETY: a live slot retains the descriptor and its class. Open slot
    // and queue changes require the custodian. Only an empty page or the
    // sole owner of a dedicated mapping can change its class.
    #[inline(always)]
    unsafe fn class(page: PagePointer) -> Class {
        unsafe { *page.as_ref().class.get() }
    }

    /// # Safety
    /// The unrefunded slot belongs to this page.
    #[inline(always)]
    pub unsafe fn funding(page: PagePointer, payload: NonNull<u8>) -> Payer {
        // SAFETY: the live slot keeps its payer tag (or dedicated descriptor)
        // immutable until settlement. The slot's charge or zero pin keeps the
        // limit record occupied.
        unsafe {
            let address = payload
                .addr()
                .get()
                .wrapping_add(*page.as_ref().payer_delta.get());
            // The page pointer has the slab mapping's provenance for a
            // small slot and the descriptor's provenance for a dedicated one.
            page.as_ptr().with_addr(address).cast::<Payer>().read()
        }
    }

    /// # Safety
    /// The offset names the payer word in this slab slot.
    #[inline(always)]
    unsafe fn payer_tag(payload: NonNull<u8>, offset: i8) -> *mut Payer {
        // SAFETY: the slab layout reserves this aligned word ahead of the prefix.
        unsafe { payload.as_ptr().offset(isize::from(offset)).cast() }
    }

    /// # Safety
    /// A live slot pins this page's metadata.
    #[inline(always)]
    pub unsafe fn kind(page: PagePointer) -> u8 {
        // SAFETY: a live slot keeps its native kind.
        unsafe { (*page.as_ref().class.get()).kind }
    }

    fn new(heap: &Arc<Heap>, class: Class, dedicated_payer: Option<Payer>) -> PagePointer {
        if returns::orphaned_pending() {
            returns::purge();
        }
        let slab = class.fits_slab();
        let (backing, start) = if slab {
            let (allocation, start) = slabs::allocate_slab(heap.shard);
            (Backing::Slab(allocation), start)
        } else {
            let headroom = if own_prefix(class.kind) == 0 { 0 } else { SLAB };
            // SAFETY: a dedicated class has a positive stride and its payload
            // starts after either zero or one slab of headroom.
            let (extent, start) = unsafe {
                slabs::Extent::allocate(heap.shard, class.stride, class.align.max(SLAB), headroom)
            };
            (Backing::Dedicated(extent), start)
        };
        Self::with_backing(heap, class, dedicated_payer, backing, start)
    }

    unsafe fn destroy(page: PagePointer) {
        // SAFETY: the caller owns the unreachable page.
        unsafe { Self::destroy_with(page, false) };
    }

    unsafe fn dispose(page: PagePointer) {
        // SAFETY: the caller owns the unreachable page.
        unsafe { Self::destroy_with(page, true) };
    }

    unsafe fn destroy_with(page: PagePointer, dispose: bool) {
        // SAFETY: no live slots or queues reference this page. Move its fields
        // out before dropping the owner and unmapping the payload.
        let page = unsafe {
            let first = (*page.as_ref().slots.get()).first;
            if first.addr().get() & (SLAB - 1) == 0 {
                dedicated_index(first)
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_mut()
                    .and_then(|index| index.remove(&first.addr().get()));
                *Box::from_raw(page.as_ptr())
            } else {
                page.as_ptr().read()
            }
        };
        if dispose {
            match page.backing {
                Backing::Slab(slab) => {
                    if let Some(memory) = crate::extent::stock() {
                        memory.dispose_slab(slab);
                    } else {
                        slab.dispose().unwrap_or_else(|_| {
                            crate::run_stop::raise(crate::run_stop::Stop::from_static(
                                b"HostMemory",
                            ))
                        });
                    }
                }
                #[expect(clippy::unreachable, reason = "only slabs are disposed here")]
                _ => unreachable!("only slabs are disposed here"),
            }
        } else if let Some(memory) = crate::extent::stock() {
            page.backing.return_to(memory.as_ref());
        } else {
            drop(page.backing);
        }
        drop(page.heap);
    }
}

/// A serial dispatcher owns the local lists. Foreign workers may publish a
/// page notification while its custodian runs, waits, or changes workers.
pub trait Observation: Sync {
    fn allocated(&self, pointer: NonNull<u8>, bytes: usize);
    fn resized(&self, pointer: NonNull<u8>, old: usize, bytes: usize);
    fn freed(&self, pointer: NonNull<u8>, bytes: usize);
}

pub struct Heap {
    #[cfg(any(
        feature = "prof",
        feature = "unit-check",
        feature = "charge-observation"
    ))]
    observation: &'static dyn Observation,
    raw_storage: Option<std::sync::Weak<dyn crate::custody::Ledger>>,
    shard: usize,
    returned: Queue<Page>,
    // An idle worker can purge detached stock while the task runs.
    cache: OnceLock<Box<Mutex<PageCache>>>,
    /// `State::listed` has slabs to trim.
    pending: Cell<bool>,
    // Either EMPTY_HEADS or the start of this heap's State allocation.
    heads: Cell<NonNull<Heads>>,
}
impl Heap {
    pub fn new(
        raw_storage: Option<std::sync::Weak<dyn crate::custody::Ledger>>,
        _observation: &'static dyn Observation,
    ) -> Self {
        Self {
            raw_storage,
            #[cfg(any(
                feature = "prof",
                feature = "unit-check",
                feature = "charge-observation"
            ))]
            observation: _observation,
            shard: crate::shards::next_shard(),
            returned: Queue::new(),
            cache: OnceLock::new(),
            pending: Cell::new(false),
            heads: Cell::new(empty_heads()),
        }
    }
}
impl Drop for Heap {
    fn drop(&mut self) {
        let heads = self.heads.get();
        if heads != empty_heads() {
            // SAFETY: this is the start of the heap's State box, and no owner outlives the heap.
            drop(unsafe { Box::from_raw(heads.cast::<State>().as_ptr()) });
        }
    }
}

// SAFETY: context custody can transfer between threads. A live slot retains
// its page and its heap independently of the context.
unsafe impl Send for Heap {}

// SAFETY: only the exclusive context custodian accesses local state. Other
// workers access the return queue and page cache through synchronization.
unsafe impl Sync for Heap {}

/// The context custodian's access to the open heap. Each operation keeps
/// custody until it returns.
struct Local<'a>(&'a Heap);

impl Local<'_> {
    #[inline(always)]
    fn head(&self, class: Class) -> Option<PagePointer> {
        // SAFETY: the context custodian owns the private heads, or reads the sentinel.
        let heads = unsafe { self.0.heads.get().as_ref() };
        heads[usize::from(class.kind)][usize::from(class.bin)]
    }

    fn pages(&mut self) -> Option<&mut State> {
        let heads = self.0.heads.get();
        if heads == empty_heads() {
            return None;
        }
        // SAFETY: a non-sentinel pointer starts this heap's State box. The
        // context custodian owns the box for the returned borrow.
        Some(unsafe { heads.cast::<State>().as_mut() })
    }

    #[inline(never)]
    #[expect(clippy::expect_used, reason = "the heap owns private pages")]
    fn private_pages(&mut self) -> &mut State {
        self.pages().expect("the heap owns private pages")
    }

    #[cold]
    #[inline(never)]
    fn ensure_pages(&mut self) -> &mut State {
        let mut heads = self.0.heads.get();
        if heads == empty_heads() {
            heads = NonNull::from(Box::leak(Box::new(State::empty()))).cast();
            self.0.heads.set(heads);
        }
        // SAFETY: the pointer starts this heap's initialized State box and the
        // custodian owns the box for the returned borrow.
        unsafe { heads.cast::<State>().as_mut() }
    }
}

#[inline(always)]
fn finish_allocation(_heap: &Heap, pointer: NonNull<u8>, class: Class) -> NonNull<u8> {
    #[cfg(any(
        feature = "unit-check",
        feature = "charge-observation",
        feature = "prof"
    ))]
    _heap.observation.allocated(pointer, class.stride);
    #[cfg(not(any(
        feature = "unit-check",
        feature = "charge-observation",
        feature = "prof"
    )))]
    let _ = class;
    pointer
}

/// The classes with non-current alignments.
type PartialKey = (u8, u8, usize);

fn partial_key(class: Class) -> PartialKey {
    (class.kind, class.bin, class.align)
}

type Heads = [[Option<PagePointer>; SLAB_BINS]; NATIVE_KINDS];

struct EmptyHeads(UnsafeCell<Heads>);

// SAFETY: the sentinel is only read. The cell lets the linker place its
// zero-initialized heads in BSS.
unsafe impl Sync for EmptyHeads {}

#[expect(clippy::unwrap_used, reason = "a static's address is non-null")]
fn empty_heads() -> NonNull<Heads> {
    static EMPTY_HEADS: EmptyHeads = EmptyHeads(UnsafeCell::new([[None; SLAB_BINS]; NATIVE_KINDS]));
    NonNull::new(EMPTY_HEADS.0.get()).unwrap()
}

// The pointer in Heap names the leading heads field and retains the provenance
// of the entire allocation when it points to a private State.
#[repr(C)]
struct State {
    /// Each slab class's current list: pages of one alignment, the
    /// key read off its first page. The first page may be empty, as the
    /// class's spare; every page after it is partial.
    heads: Heads,
    /// Every other key's partial pages, indexed by layout. Never holds an empty page or
    /// the current list's key.
    partial: HashMap<PartialKey, PagePointer, foldhash::fast::FixedState>,
    /// Spread pages to trim when the custodian parks.
    listed: Vec<PagePointer>,
}

#[derive(Default)]
struct PageCache {
    dedicated: DedicatedCache,
    /// Detached slabs, reused before claiming a fresh slab. A claim can
    /// raise the heap's slab count only when every slab is in use, so live
    /// and cached slabs together stay within peak simultaneous demand.
    slabs: Vec<PagePointer>,
    /// The heap is on `RETAINING`.
    listed: bool,
}

impl State {
    const fn empty() -> Self {
        Self {
            heads: [[None; SLAB_BINS]; NATIVE_KINDS],
            partial: HashMap::with_hasher(foldhash::fast::FixedState::with_seed(0)),
            listed: Vec::new(),
        }
    }
}

impl State {
    fn head(&mut self, class: Class) -> &mut Option<PagePointer> {
        &mut self.heads[usize::from(class.kind)][usize::from(class.bin)]
    }

    /// Unlink the class's head if the inline path filled it. Only the head may
    /// be full while linked, so a list that moves on leaves no full page behind.
    #[inline(never)]
    fn drop_full_head(&mut self, class: Class) {
        // SAFETY: this heap owns the head and its page's slots.
        unsafe {
            if let Some(page) = *self.head(class) {
                let slots = &*page.as_ref().slots.get();
                if slots.live == slots.limit {
                    self.unlink(page, class);
                }
            }
        }
    }

    /// The head's empty page, if the class keeps one.
    fn spare(&mut self, class: Class) -> Option<PagePointer> {
        // SAFETY: this heap owns the head and its page's slots.
        self.head(class)
            .filter(|&page| unsafe { (*page.as_ref().slots.get()).live == 0 })
    }

    fn available(&mut self, class: Class) -> Option<PagePointer> {
        self.drop_full_head(class);
        let wanted = partial_key(class);
        // SAFETY: this heap owns the lists. A linked page keeps its key while
        // it has a live slot, and the empty head keeps the key of the pages
        // behind it until it is rebound here.
        unsafe {
            let head = *self.head(class);
            if let Some(page) = head
                && partial_key(Page::class(page)) == wanted
            {
                // Prefer partial pages, so the empty head is the last resort.
                let slots = &*page.as_ref().slots.get();
                return Some(if slots.live == 0 {
                    slots.next.unwrap_or(page)
                } else {
                    page
                });
            }
            // Switch the class to the wanted key: file the current list's
            // partial pages under their key and take the wanted key's list.
            let spare = head.filter(|&page| (*page.as_ref().slots.get()).live == 0);
            let filed = match (head, spare) {
                (Some(page), Some(_)) => (*page.as_ref().slots.get()).next.take(),
                (head, None) => head,
                (None, Some(_)) => None,
            };
            if let Some(page) = filed {
                Page::set_head(page, false);
                let slots = &mut *page.as_ref().slots.get();
                slots.previous = None;
                let displaced = self.partial.insert(partial_key(Page::class(page)), page);
                debug_assert!(displaced.is_none(), "the current list's key is never filed");
            }
            let list = if self.partial.is_empty() {
                None
            } else {
                self.partial.remove(&wanted)
            };
            let Some(page) = spare else {
                *self.head(class) = list;
                if let Some(page) = list {
                    Page::set_head(page, true);
                }
                return list;
            };
            // The empty head stays first, rebound to the wanted key, with the
            // wanted partial pages after it. The same bin keeps its stride.
            if Page::class(page).align != class.align {
                Page::reuse(page, class, None);
            }
            Page::set_head(page, true);
            let slots = &mut *page.as_ref().slots.get();
            slots.previous = None;
            slots.next = list;
            if let Some(first) = list {
                (*first.as_ref().slots.get()).previous = Some(page);
            }
            // Prefer partial pages, so the empty head is the last resort.
            Some(list.unwrap_or(page))
        }
    }

    /// File the class's current list under its key, leaving the class with
    /// no current list.
    /// # Safety
    /// The heap is exclusively held, and the class has no spare.
    unsafe fn file_current(&mut self, class: Class) {
        self.drop_full_head(class);
        // SAFETY: as the caller states; the current list's pages are partial
        // and its key is never filed while it is current.
        unsafe {
            if let Some(first) = self.head(class).take() {
                Page::set_head(first, false);
                let displaced = self.partial.insert(partial_key(Page::class(first)), first);
                debug_assert!(displaced.is_none(), "the current list's key is never filed");
            }
        }
    }

    /// Link a page that is in no list. A page of the current list's key, or
    /// any page while the class has none, goes first in the current list; a
    /// partial page of another key goes first in its own list. An empty page
    /// of another key never comes here: it becomes the spare after the
    /// current list is filed, or joins the empty cache.
    unsafe fn link(&mut self, page: PagePointer, class: Class) {
        self.drop_full_head(class);
        // SAFETY: exclusively held heap; a linked page's key is fixed.
        unsafe {
            let key = partial_key(Page::class(page));
            let head = *self.head(class);
            let live = (*page.as_ref().slots.get()).live;
            let next = match head {
                None => {
                    // No current list: the key's filed pages, if any, follow.
                    if self.partial.is_empty() {
                        None
                    } else {
                        self.partial.remove(&key)
                    }
                }
                Some(first) if partial_key(Page::class(first)) == key => {
                    let first_slots = &mut *first.as_ref().slots.get();
                    if first_slots.live == 0 {
                        // The spare stays first; the partial page goes after it.
                        debug_assert!(live != 0, "a class keeps one spare");
                        let slots = &mut *page.as_ref().slots.get();
                        slots.previous = Some(first);
                        slots.next = first_slots.next.replace(page);
                        if let Some(next) = slots.next {
                            (*next.as_ref().slots.get()).previous = Some(page);
                        }
                        return;
                    }
                    Page::set_head(first, false);
                    Some(first)
                }
                Some(_) => {
                    debug_assert!(live != 0, "an empty page of another key is cached");
                    let next = self.partial.insert(key, page);
                    let slots = &mut *page.as_ref().slots.get();
                    slots.previous = None;
                    slots.next = next;
                    if let Some(next) = next {
                        (*next.as_ref().slots.get()).previous = Some(page);
                    }
                    return;
                }
            };
            Page::set_head(page, true);
            let slots = &mut *page.as_ref().slots.get();
            slots.previous = None;
            slots.next = next;
            if let Some(next) = next {
                (*next.as_ref().slots.get()).previous = Some(page);
            }
            *self.head(class) = Some(page);
        }
    }

    unsafe fn unlink(&mut self, page: PagePointer, class: Class) {
        // SAFETY: exclusively held heap; this page is in the current list or
        // in its key's partial list, whose key it keeps while linked.
        unsafe {
            let slots = &mut *page.as_ref().slots.get();
            let previous = slots.previous.take();
            let next = slots.next.take();
            if let Some(next) = next {
                (*next.as_ref().slots.get()).previous = previous;
            }
            if let Some(previous) = previous {
                (*previous.as_ref().slots.get()).next = next;
            } else if slots.head {
                slots.head = false;
                slots.watch = slots.watch.max(1);
                if let Some(next) = next {
                    Page::set_head(next, true);
                }
                *self.head(class) = next;
            } else {
                let key = partial_key(Page::class(page));
                match next {
                    Some(next) => {
                        self.partial.insert(key, next);
                    }
                    None => {
                        self.partial.remove(&key);
                    }
                }
            }
        }
    }
}

impl PageCache {
    fn list_retaining(&mut self, heap: &Arc<Heap>) {
        if !self.listed && !crate::unit::untied() {
            let mut heaps = RETAINING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            heaps.push(Arc::clone(heap));
            RETAINING_HEAPS.fetch_add(1, Ordering::Relaxed);
            self.listed = true;
        }
    }

    fn purge_slabs(&mut self) {
        for page in self.slabs.drain(..) {
            // SAFETY: the cache exclusively owns these empty, unlisted slabs.
            unsafe { Page::dispose(page) };
        }
    }
}

impl Heap {
    fn cache(&self) -> &Mutex<PageCache> {
        self.cache.get_or_init(Box::default)
    }

    /// # Safety
    /// The caller has exclusive context custody. The heap is open.
    pub unsafe fn collect_returns(&self) {
        // SAFETY: context custody excludes close and other open consumers.
        let mut batch = unsafe { self.returned.take() };
        while let Some((page, mut slots)) = batch.pop() {
            while let Some(payload) = slots.pop() {
                // SAFETY: the batch owns the slot and its live count.
                unsafe { release_local(Local(self), page, payload) };
            }
        }
    }

    #[inline(always)]
    /// # Safety
    /// The caller holds exclusive custody of the open heap, provides a valid block
    /// layout and keeps the admitted payer alive until the slot is settled.
    pub unsafe fn allocate(
        heap: &Arc<Self>,
        payer: Payer,
        bytes: usize,
        align: usize,
        kind: u8,
        growable: bool,
    ) -> NonNull<u8> {
        // SAFETY: the context pins this open heap under exclusive custody.
        let payload = unsafe { Self::allocate_owned(heap, payer, bytes, align, kind, growable) };
        payload
    }

    /// # Safety
    /// The caller has exclusive context custody. The heap is open.
    #[inline]
    unsafe fn allocate_owned(
        heap: &Arc<Self>,
        payer: Payer,
        bytes: usize,
        align: usize,
        kind: u8,
        growable: bool,
    ) -> NonNull<u8> {
        // Keep heap creation and allocation misses out of the hit path.
        let Some(class) = Class::direct(bytes, align, kind, growable) else {
            // SAFETY: the custodian owns the open heap.
            return unsafe { Self::allocate_slow(heap, payer, bytes, align, kind, growable) };
        };
        let state = Local(heap);
        // SAFETY: this heap owns its queues. A matching head can hand out
        // a free slot and may stay linked when full until the list next moves.
        // Direct classes are below a native page, so they always fit a slab.
        unsafe {
            if let Some(page) = state.head(class)
                && (*page.as_ref().class.get()).align == class.align
            {
                let slots = &*page.as_ref().slots.get();
                if !slots.free.is_null() {
                    let pointer = Self::take(page, payer, class, bytes);
                    return finish_allocation(heap, pointer, class);
                }
                if slots.live < slots.limit && !heap.returned.pending() {
                    return Self::extend_take(state, page, payer, bytes);
                }
            }
            Self::allocate_slow(heap, payer, bytes, align, kind, growable)
        }
    }

    /// Extend `page`'s empty free list, then take its head. A miss of the
    /// inline path, called last with the page's own class so the hit
    /// neither saves registers nor spills its class.
    /// # Safety
    /// As [`Self::take`], with the exclusive heap custody held as `state`.
    #[cold]
    #[inline(never)]
    unsafe fn extend_take(
        mut state: Local<'_>,
        page: PagePointer,
        payer: Payer,
        bytes: usize,
    ) -> NonNull<u8> {
        // SAFETY: the caller's contract; the live page keeps its key.
        unsafe {
            let class = Page::class(page);
            let heap = state.0;
            let pages = state.private_pages();
            extend(heap, pages, page, class);
            let pointer = Self::take(page, payer, class, bytes);
            finish_allocation(heap, pointer, class)
        }
    }

    /// # Safety
    /// The caller owns the heap and the page has a free slab slot or an unused dedicated slot.
    #[inline(always)]
    unsafe fn take(page: PagePointer, payer: Payer, class: Class, bytes: usize) -> NonNull<u8> {
        // SAFETY: the caller owns the page's slots.
        unsafe {
            let slots = &mut *page.as_ref().slots.get();
            let pointer = if class.slab {
                let free = NonNull::new_unchecked(slots.free);
                #[cfg(feature = "memcheck")]
                allocation_check::link_access(free, true);
                slots.free = free.cast::<*mut u8>().read();
                Page::payer_tag(free, class.payer_offset).write(payer);
                free
            } else {
                // A dedicated page has one slot. Its descriptor holds the
                // address and payer without faulting in the payload.
                slots.bump = 1;
                slots.first
            };
            slots.live += 1;
            #[cfg(feature = "memcheck")]
            {
                slots.checked_bytes = bytes;
                allocation_check::allocated(pointer, bytes, class.kind);
            }
            #[cfg(not(feature = "memcheck"))]
            let _ = bytes;
            pointer
        }
    }

    #[cold]
    #[inline(never)]
    unsafe fn allocate_slow(
        heap: &Arc<Self>,
        payer: Payer,
        bytes: usize,
        align: usize,
        kind: u8,
        growable: bool,
    ) -> NonNull<u8> {
        // SAFETY: only the context custodian consumes an open heap's returns.
        unsafe { heap.collect_returns() };
        let mut state = Local(heap);
        let class = Class::for_block(bytes, align, kind, growable).unwrap_or_else(host_memory);
        // SAFETY: this heap owns all queues and the live slot until publication.
        unsafe {
            let slab = class.fits_slab();
            let pages = state.ensure_pages();
            let ready = if slab { pages.available(class) } else { None };
            let dedicated_payer = (!slab).then_some(payer);
            // A new extent can park on the memory thread. The idle purge
            // must be able to acquire this cache during that park.
            let cached = || {
                let mut cache = heap
                    .cache()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if slab {
                    cache.slabs.pop()
                } else {
                    cache.dedicated.take(class)
                }
            };
            let page = if let Some(page) = ready {
                page
            } else if let Some(page) = cached() {
                Page::reuse(page, class, dedicated_payer);
                if slab && (*page.as_ref().spread.get()).spread {
                    list(heap, pages, page);
                }
                page
            } else {
                Page::new(heap, class, dedicated_payer)
            };
            if !slab {
                let payload = (*page.as_ref().slots.get()).first;
                let backing = page.as_ref().backing.dedicated();
                let reused_reservation = backing.start_allocation(class.stride);
                let before = backing.backed(payload);
                let after = backing.use_extent(payload, class.stride);
                heap.cache()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .dedicated
                    .add_live(0, after, after > before, reused_reservation);
            } else if (*page.as_ref().slots.get()).free.is_null() {
                extend(heap, pages, page, class);
            }
            let pointer = Self::take(page, payer, class, bytes);
            let slots = &*page.as_ref().slots.get();
            if slots.live == slots.limit {
                if ready.is_some() {
                    pages.unlink(page, class);
                }
            } else if ready.is_none() {
                pages.link(page, class);
            }
            finish_allocation(heap, pointer, class)
        }
    }

    /// Whether the heap has pages to trim while its custodian waits.
    #[inline]
    /// # Safety
    /// The caller is the context custodian or its dispatcher during handoff.
    pub unsafe fn pending(&self) -> bool {
        self.pending.get() || self.returned.pending()
    }

    /// Collect foreign returns and discard native pages holding no live slot.
    ///
    /// # Safety
    /// The caller has exclusive context custody. The heap is open.
    #[cold]
    #[inline(never)]
    pub unsafe fn trim(&self) {
        // SAFETY: the dispatcher owns this heap throughout the trim.
        unsafe { self.collect_returns() };
        let mut local = Local(self);
        self.pending.set(false);
        let Some(state) = local.pages() else {
            return;
        };
        // Untied units park through their own dispatcher, which does not
        // call the worker's delayed purge.
        if crate::unit::untied()
            && let Some(cache) = self.cache.get()
        {
            cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .purge_slabs();
        }
        let mut listed = std::mem::take(&mut state.listed);
        for page in listed.drain(..) {
            // SAFETY: listed pages are live slab pages owned by this heap;
            // close empties the list before destroying any of them.
            unsafe { trim_page(page) };
        }
        state.listed = listed;
    }

    /// Detach every local cache before handing the live counts to
    /// the workers that will retire the remaining slots.
    ///
    /// # Safety
    /// The caller has exclusive context custody and closes this heap once.
    pub unsafe fn close(&self) {
        let mut local = Local(self);
        if let Some(state) = local.pages() {
            state.listed.clear();
            state.partial = HashMap::default();
            for head in state.heads.as_flattened_mut() {
                if let Some(page) = *head {
                    *head = None;
                    // SAFETY: a live head pins itself and any empty head is detached.
                    unsafe {
                        if (*page.as_ref().slots.get()).live == 0 {
                            Page::destroy(page);
                        }
                    }
                }
            }
        }
        if let Some(cache) = self.cache.get() {
            let cache = std::mem::take(
                &mut *cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            if cache.listed {
                // An idle worker may have taken the entry already.
                let mut heaps = RETAINING
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(index) = heaps
                    .iter()
                    .position(|heap| ptr::eq(Arc::as_ptr(heap), self))
                {
                    heaps.swap_remove(index);
                    RETAINING_HEAPS.fetch_sub(1, Ordering::Relaxed);
                }
            }
            for page in cache.dedicated.into_pages().chain(cache.slabs) {
                // SAFETY: detached from the cache, with no outstanding slots.
                unsafe { Page::destroy(page) };
            }
        }
        // SAFETY: no code can access the open slot records after this handoff.
        unsafe { returns::retire(self.returned.close()) };
    }
}

use crate::extent::page_bytes;

use crate::extent::host_memory;

#[cfg(feature = "memcheck")]
use crate::allocation_check;

#[cfg(feature = "unit-check")]
mod inspection;
/// # Safety
/// The backing owns a single unpublished aligned slot, the caller holds the
/// open heap's custody, and the admitted charge pins the payer.
pub(crate) unsafe fn dedicated_buffer(
    heap: &Arc<Heap>,
    payer: Payer,
    size: usize,
    backing: Backing,
    start: NonNull<u8>,
) -> NonNull<u8> {
    let class =
        Class::dedicated(size, 4096, abi_layout::NATIVE_PLAIN, false).unwrap_or_else(host_memory);
    let page = Page::with_backing(heap, class, Some(payer), backing, start);
    // SAFETY: the single slot is newly allocated and unpublished. Its payer
    // is installed before the carrier can reach application code.
    unsafe {
        let slots = &mut *page.as_ref().slots.get();
        slots.live = 1;
        slots.bump = 1;
    }
    #[cfg(any(feature = "unit-check", feature = "memcheck"))]
    unsafe {
        crate::checked_heap::allocated(start, size)
    };
    finish_allocation(heap, start, class)
}

pub mod allocation;
