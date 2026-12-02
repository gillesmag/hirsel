//! Task-local limit table. Bytes retain payer slots; only scope handles
//! and union edges use structural pins. The free list retains each unused slot's
//! pin for its next scope. Remote events never touch local fields.
//! Admission and refund invariants bound the wrapping native balance updates.
//! User-visible size arithmetic, Capacity and count-increment overflow stay checked.
use crate::limit::{Capacity, LimitRecord};
use hirsel_core_layout::abi_layout;
mod admit;
pub mod charge;
#[cfg(any(feature = "unit-check", feature = "testing"))]
mod inject;
#[cfg(any(feature = "unit-check", feature = "testing"))]
pub use inject::AdmissionSite;
mod isolate;
pub use isolate::ISOLATE_CELL;
mod refunds;
use crate::mailbox::Mailbox;
use refunds::{Handover, Inbox, Queue, Remote};
use std::{
    cell::{Cell, UnsafeCell},
    ptr::NonNull,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

mod drain;
#[cfg(feature = "unit-check")]
mod inspection;

mod pool;
mod root;
pub use pool::DomainPool;
use root::{Expanded, FullSlot};
mod operations;
pub use operations::Operations;

#[repr(C)]
#[derive(Clone, Copy)]
struct Live {
    owner: u64,
    capacity: u64,
    parent: Option<Payer>,
    inbox: NonNull<Inbox>,
}
impl Live {
    const EMPTY: Self = Self {
        owner: 0,
        capacity: 0,
        parent: None,
        inbox: NonNull::dangling(),
    };
}
// Shared routing and lifetime data is separate from the ABI balances. A
// foreign commit can inspect links or change pins while the owner debits.
#[repr(C)]
struct Links {
    live: Live,
    refs: usize,
    // The union edge owns a pin, just like the lexical parent in Live.
    parent: Option<Payer>,
    next_free: Option<NonNull<Slot>>,
    rank: u32,
    #[cfg(any(feature = "unit-check", feature = "testing"))]
    occupied: bool,
    /// The record's limit ordinal in its unit's recording (recording.md).
    #[cfg(feature = "record")]
    ordinal: u64,
}
#[repr(C, align(32))]
pub struct Slot {
    local: UnsafeCell<LimitRecord>,
    /// Frozen at SLOT_DOMAIN. Set before the slot is published and never
    /// changed, so a live payer word always leads to its domain.
    domain: NonNull<Domain>,
    detail: Cell<SlotDetail>,
}

// The embedded root stores its capacity while compact, and the address of its
// routing state once expanded. Every nested slot stores its routing state.
#[derive(Clone, Copy)]
union SlotDetail {
    capacity: u64,
    state: NonNull<SlotState>,
}

#[repr(C)]
struct SlotState {
    children: UnsafeCell<Option<std::sync::Arc<DomainPool>>>,
    links: UnsafeCell<Links>,
    pending: AtomicU64,
    pending_zeros: AtomicUsize,
    next_pending: UnsafeCell<Option<NonNull<Slot>>>,
    /// The dirty slots this record leads, while it is a union-find root.
    queue: UnsafeCell<Queue>,
    handover: Cell<Option<Handover>>,
    #[cfg(feature = "unit-check")]
    id: usize,
}
#[repr(C)]
struct Forest {
    // Frozen at LIMIT_FAST_FREE (offset 0) for inline reusable-slot fast paths.
    free: Option<NonNull<Slot>>,
    // Points to the first slot in the same domain allocation.
    first: NonNull<Slot>,
    slots: crate::limit::SlotPages<FullSlot>,
    // Read/written only after the last local handle retires.
    retired_bytes: u64,
    zeros: usize,
    #[cfg(any(feature = "unit-check", feature = "testing"))]
    attempts: usize,
    #[cfg(any(feature = "unit-check", feature = "testing"))]
    fail: Option<(usize, bool)>,
    #[cfg(feature = "testing")]
    sweep: Option<inject::Sweep>,
}
impl Forest {
    fn first(&self) -> &Slot {
        // SAFETY: the enclosing domain owns this slot and outlives the forest.
        unsafe { self.first.as_ref() }
    }

    fn slots(&self) -> impl Iterator<Item = &Slot> {
        std::iter::once(self.first()).chain(self.slots.iter().map(|full| &full.slot))
    }

    fn outstanding(&self) -> u64 {
        // SAFETY: retirement has exclusive custody of all local balances.
        if self.slots.is_empty() {
            unsafe { (*self.first().local.get()).outstanding }
        } else {
            self.slots()
                .map(|slot| unsafe { (*slot.local.get()).outstanding })
                .sum()
        }
    }

    #[inline(always)]
    fn record(&self, payer: Payer) -> &Links {
        // SAFETY: the payer is pinned and the caller owns routing as the
        // running owner or through the retired mailbox.
        unsafe { &*payer.links() }
    }
    #[inline(always)]
    fn record_mut(&mut self, payer: Payer) -> &mut Links {
        // SAFETY: as record, with exclusive access to the links.
        unsafe { &mut *payer.links() }
    }
    #[inline]
    fn retain(&mut self, payer: Payer) {
        self.record_mut(payer).refs += 1;
    }
    fn release(&mut self, mut payer: Payer) {
        loop {
            let r = self.record_mut(payer);
            r.refs -= 1;
            if r.refs != 0 || unsafe { (*payer.local()).outstanding } != 0 {
                return;
            }
            let parent = r.parent.or(r.live.parent);
            // SAFETY: a queued slot pins its root through its charge or edge.
            debug_assert!(unsafe { (*payer.slot().state().queue.get()).is_empty() });
            // The free list takes over the final slot pin until its next use.
            r.refs = 1;
            r.parent = None;
            r.rank = 0;
            // SAFETY: the initialized record and its domain stay live through release.
            unsafe { r.live.inbox.as_ref().release(payer.domain()) };
            r.live = Live::EMPTY;
            #[cfg(any(feature = "unit-check", feature = "testing"))]
            {
                r.occupied = false;
            }
            unsafe { &mut *payer.slot().state().children.get() }.take();
            self.return_vacant(payer.0);
            if let Some(parent) = parent {
                payer = parent;
            } else {
                return;
            }
        }
    }
    #[cold]
    fn fresh(&mut self, domain: NonNull<Domain>) -> NonNull<Slot> {
        let full = self.slots.fresh(|id| FullSlot::vacant(domain, id));
        // SAFETY: fresh installed this unpublished record in its final page.
        unsafe { FullSlot::bind(full) }
    }

    #[inline(always)]
    fn pop_vacant(&mut self) -> Option<NonNull<Slot>> {
        let slot = self.free?;
        // SAFETY: the running owner uniquely owns each vacant slot.
        self.free = unsafe { (*slot.as_ref().state_expanded().links.get()).next_free };
        Some(slot)
    }

    #[inline(always)]
    fn return_vacant(&mut self, slot: NonNull<Slot>) {
        // SAFETY: the caller transfers this unoccupied slot's lease.
        unsafe { (*slot.as_ref().state_expanded().links.get()).next_free = self.free };
        self.free = Some(slot);
    }

    #[inline(always)]
    fn take(&mut self, domain: NonNull<Domain>, live: Live) -> Payer {
        let slot = self.pop_vacant().unwrap_or_else(|| self.fresh(domain));
        Self::initialize(slot, live)
    }
    #[inline(always)]
    fn initialize(slot: NonNull<Slot>, live: Live) -> Payer {
        // SAFETY: the free list transfers its sole pin; charge and union rank are zero.
        unsafe { (*slot.as_ref().local.get()).available = live.capacity };
        let r = unsafe { &mut *slot.as_ref().state_expanded().links.get() };
        r.parent = None;
        r.rank = 0;
        r.next_free = None;
        // SAFETY: the domain-owned inbox is pinned by the parent/task creating this record.
        unsafe { live.inbox.as_ref().retain() };
        r.live = live;
        #[cfg(any(feature = "unit-check", feature = "testing"))]
        {
            r.occupied = true;
        }
        #[cfg(feature = "record")]
        {
            // SAFETY: the domain is set before any slot is initialized.
            let made = unsafe { &slot.as_ref().domain.as_ref().expanded().made };
            r.ordinal = made.replace(made.get() + 1);
        }
        Payer(slot)
    }
    fn root(&self, mut payer: Payer) -> Payer {
        while let Some(parent) = self.record(payer).parent {
            payer = parent;
        }
        payer
    }
    #[inline(always)]
    fn find(&mut self, payer: Payer) -> Payer {
        match self.record(payer).parent {
            None => payer,
            Some(parent) if self.record(parent).parent.is_none() => parent,
            Some(_) => self.compress(payer),
        }
    }
    #[cold]
    fn compress(&mut self, payer: Payer) -> Payer {
        let root = self.root(payer);
        let mut node = payer;
        while let Some(p) = self.record(node).parent {
            if p == root {
                break;
            }
            self.retain(root);
            self.record_mut(node).parent = Some(root);
            // Transfer the old edge to this traversal until its next step.
            if node != payer {
                self.release(node);
            }
            node = p;
        }
        if node != payer {
            self.release(node);
        }
        root
    }
    /// Join the records and return (winner, loser). The caller gives the
    /// winner the loser's queued slots (`Remote::unite`).
    fn merge(&mut self, child: Payer, original_parent: Payer, unused: u64) -> (Payer, Payer) {
        let parent = self.find(original_parent);
        // SAFETY: the recipient owns both the original parent and the merged
        // record through this fold.
        let available = unsafe { (*parent.local()).available };
        #[cfg(feature = "prof")]
        parent.observe(available);
        let parent_available = available.wrapping_add(unused);
        let parent_live = self.record(parent).live;
        let (winner, loser) = if self.record(child).rank > self.record(parent).rank {
            (child, parent)
        } else {
            if self.record(child).rank == self.record(parent).rank {
                self.record_mut(parent).rank += 1;
            }
            (parent, child)
        };
        let previous_inbox = self.record(winner).live.inbox;
        if previous_inbox != parent_live.inbox {
            // SAFETY: the winner's replacement transfers its live-record pin.
            unsafe {
                parent_live.inbox.as_ref().retain();
                previous_inbox.as_ref().release(winner.domain());
            }
        }
        self.record_mut(winner).live = parent_live;
        unsafe { (*winner.local()).available = parent_available };
        #[cfg(feature = "prof")]
        parent
            .domain()
            .operations
            .forward(parent.local().addr(), winner.local().addr());
        self.retain(winner);
        self.record_mut(loser).parent = Some(winner);
        self.release(original_parent);
        (winner, loser)
    }

    fn refund(&mut self, payer: Payer, bytes: u64) {
        if bytes == 0 {
            self.zeros -= 1;
            self.release(payer);
        } else {
            let root = self.find(payer);
            self.refund_rooted(payer, root, bytes);
        }
    }
    #[inline(always)]
    fn refund_rooted(&mut self, payer: Payer, root: Payer, bytes: u64) {
        if bytes == 0 {
            self.zeros -= 1;
            self.release(payer);
            return;
        }
        // SAFETY: the recipient owns credits along this ordered route.
        let outstanding = unsafe {
            let recipient = root.local();
            #[cfg(feature = "prof")]
            root.observe((*recipient).available);
            (*recipient).available = (*recipient).available.wrapping_add(bytes);
            let original = payer.local();
            (*original).outstanding = (*original).outstanding.wrapping_sub(bytes);
            (*original).outstanding
        };
        if self.record(payer).refs == 0 && outstanding == 0 {
            self.record_mut(payer).refs = 1;
            self.release(payer);
        }
    }
}
#[repr(C)]
struct Domain {
    /// Frozen at DOMAIN_PENDING: set with every posted refund and lowered
    /// only when the domain has none queued. Emitted Arc events read it
    /// through the payer's slot and skip their hook while it is clear.
    pending: AtomicBool,
    retire: Mutex<()>,
    // The scheduler publishes its trait object once; each Domain holds one word.
    operations: &'static &'static dyn Operations,
    /// Zero for native domains, otherwise the same unique Unit or tied thread.
    owner: u64,
    handles: Cell<usize>,
    zeros: Cell<usize>,
    run_owned: AtomicU64,
    mail: Mailbox,
    extra: std::cell::OnceCell<Box<Expanded>>,
    // Present only for domains allocated in a helper pool page.
    release_pool_slot: Option<unsafe fn(NonNull<Domain>)>,
    inbox: Inbox,
    first: UnsafeCell<Slot>,
}
#[derive(Clone, Copy)]
struct Binding {
    domain: NonNull<Domain>,
    inbox: NonNull<Inbox>,
}

crate::moved_tls! { static BOUND: Option<Binding> = None; }

/// # Safety
/// The suspended dispatch owner must keep its funding domain pinned across the callback.
pub unsafe fn preserve_binding<R>(run: impl FnOnce() -> R) -> R {
    struct Restore(Option<Binding>);
    impl Drop for Restore {
        fn drop(&mut self) {
            Funding::unbind();
            BOUND.set(self.0);
        }
    }
    // The saved binding keeps its existing pin until it is restored.
    let _restore = Restore(BOUND.take());
    run()
}
#[inline(always)]
pub fn check_unbound() {
    if BOUND.get_here().is_some() {
        crate::run_stop::raise(crate::run_stop::Stop::from_static(b"UntiedParkBound"));
    }
}
/// One pointer to a stable task-table slot. The slot's outstanding bytes keep
/// both it and its table alive. No per-block reference count or allocation.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Payer(NonNull<Slot>);
mod payer;
/// Safe task-local scope handle. Allocations retain bytes, never these handles.
#[repr(C)]
pub struct Funding {
    // An owner event can install a ranked union while a caller borrows Context.
    payer: Cell<Payer>,
}
impl Funding {
    pub fn new_root(&self, capacity: u64) -> Self {
        // SAFETY: the new table uses the active scheduler of this funding domain.
        unsafe { Self::root(capacity, self.payer.get().domain().operations) }
    }

    /// # Safety
    /// The caller keeps the slot pinned by a live handle or charge through
    /// every use of this copy, including after any handover.
    #[inline(always)]
    pub unsafe fn payer(&self) -> Payer {
        self.payer.get()
    }

    /// # Safety
    /// The scheduler serializes access to this domain and its derived handles.
    /// Callbacks may switch tasks only at the indicated commit or poll points.
    pub unsafe fn root(capacity: u64, operations: &'static &'static dyn Operations) -> Self {
        let domain = Box::new(Domain::new(capacity, operations, None));
        // SAFETY: the box pins the freshly constructed domain through its last refund.
        unsafe { Domain::publish(NonNull::from(Box::leak(domain))) }
    }
    pub fn native(&self) {
        // SAFETY: context_new calls this before publishing the fresh native context.
        unsafe {
            (*self.payer.get().slot().domain.as_ptr()).owner = 0;
        }
        self.bind();
    }
    #[inline(always)]
    pub fn bind(&self) {
        let payer = self.payer.get().canonical();
        let domain = payer.slot().domain;
        // SAFETY: the live record pins its inbox through this dispatch binding.
        let inbox = payer.inbox();
        let previous = BOUND.get();
        if previous.is_some_and(|old| old.inbox == inbox) {
            return;
        }
        // Pin until unbind, including while a hand-over moves the last record.
        unsafe { inbox.as_ref().retain() };
        BOUND.set(Some(Binding { domain, inbox }));
        if let Some(old) = previous {
            // SAFETY: the old binding held the inbox pin until this replacement.
            unsafe { old.inbox.as_ref().release(old.domain.as_ref()) };
        }
    }
    pub fn unbind() {
        if let Some(binding) = BOUND.take() {
            // SAFETY: the task that owns this binding remains pinned until unbind.
            unsafe { binding.inbox.as_ref().release(binding.domain.as_ref()) };
        }
    }
    /// Whether `drain` would fold anything for this thread's owner: its bound
    /// inbox or the mailbox, or else the domain's word.
    #[inline(always)]
    pub fn pending(&self) -> bool {
        let domain = self.payer.get().slot().domain;
        // SAFETY: the current Funding and dispatch binding pin their state.
        unsafe {
            match BOUND.get().filter(|binding| binding.domain == domain) {
                Some(binding) => domain.as_ref().bound_pending(binding.inbox.as_ref()),
                None => domain.as_ref().pending.load(Ordering::Acquire),
            }
        }
    }

    pub fn fast(&self) -> *mut LimitRecord {
        self.payer.get().canonical().local()
    }
    #[inline(always)]
    pub fn available(&self) -> u64 {
        // SAFETY: this handle pins its canonical local record.
        unsafe { (*self.fast()).available }
    }
    pub fn capacity(&self) -> u64 {
        if self.payer.get().domain().compact() {
            return self.payer.get().domain().initial_capacity();
        }
        // SAFETY: this handle pins its canonical live limit record.
        unsafe { (*self.payer.get().canonical().links()).live.capacity }
    }
    /// Whether the live limit is a unit's root, reserved from no other (MEM-19).
    pub fn is_root(&self) -> bool {
        if self.payer.get().domain().compact() {
            return true;
        }
        // SAFETY: this handle pins its canonical live limit record.
        let links = unsafe { &*self.payer.get().canonical().links() };
        links.live.parent.is_none()
    }

    #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
    pub fn observation_capacity(&self) -> u64 {
        self.capacity()
    }
    #[cfg(feature = "testing")]
    pub fn set_test_available(&self, bytes: u64) {
        // SAFETY: the process fixture exclusively owns its live root record.
        let payer = self.payer.get().canonical();
        let record = unsafe { &mut *payer.local() };
        let live = unsafe { &mut (*payer.links()).live };
        let reserved = live.capacity.wrapping_sub(record.available);
        // A sample may choose u64::MAX after startup. Its synthetic allowance
        // and prepaid startup use the same modular balances as the fixture.
        live.capacity = bytes.wrapping_add(reserved);
        record.available = bytes;
    }
    pub fn admit(&self, bytes: Option<u64>) -> Result<(), Capacity> {
        self.payer.get().canonical().admit(bytes)
    }
    /// A model unit's admission (units_ledger): no injection and no capacity
    /// event; a refusal returns what is available. The bytes stay
    /// outstanding on the returned canonical payer until `unit_refund`.
    /// # Safety
    /// Use the payer only on the owning unit while the handle or this charge
    /// pins its slot. A zero charge supplies no pin. Settle each charged byte once.
    #[inline]
    pub unsafe fn unit_charge(&self, bytes: u64) -> Result<Payer, u64> {
        let payer = self.payer.get();
        // SAFETY: as in `unit_refund`, only this unit reads its links.
        let payer = if payer.domain().compact() || unsafe { (*payer.links()).parent.is_none() } {
            payer
        } else {
            payer.canonical()
        };
        // SAFETY: the unit's handle pins its canonical local record.
        let r = unsafe { &mut *payer.local() };
        if bytes > r.available {
            return Err(r.available);
        }
        r.available -= bytes;
        r.outstanding += bytes;
        Ok(payer)
    }
    #[cfg(feature = "unit-check")]
    pub fn refund(&self, bytes: u64) {
        self.payer.get().refund(bytes);
    }
    pub fn reserve(&self, bytes: u64) -> Result<Self, Capacity> {
        self.admit(Some(bytes))?;
        Ok(self.payer.get().prepaid(bytes))
    }
    pub fn owner(&self) -> u64 {
        let payer = self.payer.get();
        if payer.domain().compact() {
            return payer.domain().inbox.owner();
        }
        payer.forest().record(payer).live.owner
    }
    pub fn task_owner(&self, owner: u64) {
        let payer = self.payer.get().canonical();
        if payer.domain().compact() && payer.domain().inbox.owner() == owner {
            return;
        }
        let old = payer.forest().record(payer).live;
        if old.owner != owner {
            let domain = payer.domain();
            // SAFETY: Funding methods run on the owner Unit.
            let remote = unsafe { &mut *domain.remote() };
            remote.reap(domain);
            let inbox = remote.inbox(owner);
            // SAFETY: the replacing live record takes over this inbox pin.
            unsafe { inbox.as_ref().retain() };
            let live = &mut payer.forest().record_mut(payer).live;
            live.owner = owner;
            live.inbox = inbox;
            // SAFETY: the map retains the previous inbox until the next reap.
            unsafe { old.inbox.as_ref().release(domain) };
            remote.relink(payer.0, old.inbox);
        }
    }

    /// The receiving limit and its task at the current hand-over position.
    fn handover_destination(&self) -> (Payer, u64) {
        let child = self.payer.get();
        let parent = child.forest().record(child).live.parent.unwrap().root();
        let owner = parent.forest().record(parent).live.owner;
        (parent, owner)
    }

    /// Close an unused grant or a cause cell's private reservation.
    /// # Safety
    /// This child reservation remains open and its owner closes it exactly once.
    pub unsafe fn end(&self) {
        let (_, owner) = self.handover_destination();
        if owner != crate::tasks::running::current_id() {
            #[cfg(feature = "record")]
            self.payer.get().domain().operations.before_commit();
        }
        crate::cell::withdraw_limit(self.payer.get().address());
        let (_, owner) = self.handover_destination();
        if owner == crate::tasks::running::current_id() {
            self.merge_with_parent();
        } else {
            // A mailbox drain inside an operation: a take-point position.
            #[cfg(feature = "record")]
            crate::recording::group::Group::reach(crate::tasks::running::current_group());
            self.drain_notified();
            self.transfer();
        }
    }

    /// The old owner folds before publishing the hand-over. The link routes
    /// later refunds immediately. Only the recipient completes the ranked union
    /// and applies the unused reservation, at its next event.
    pub fn handover(&mut self, creator: u64) {
        let active = self.owner();
        let (_, owner) = self.handover_destination();
        if owner != active || creator != active {
            #[cfg(feature = "record")]
            self.payer.get().domain().operations.before_commit();
        }
        #[cfg(feature = "record")]
        crate::recording::group::Group::reach(crate::tasks::running::current_group());
        self.drain();
        let child = self.payer.get();
        crate::cell::withdraw_limit(child.address());
        let live = child.forest().record(child).live;
        let (_, owner) = self.handover_destination();
        if owner != live.owner {
            self.transfer();
        } else if creator != live.owner {
            let unused = unsafe { (*child.local()).available };
            child.domain().operations.record_refund(owner, unused);
            self.exit();
        } else {
            self.exit();
        }
    }

    fn transfer(&self) {
        let child = self.payer.get();
        let d = child.domain();
        let (parent, owner) = self.handover_destination();
        let unused = unsafe { (*child.local()).available };
        d.operations.record_refund(owner, unused);
        {
            // SAFETY: Funding methods run on the owner Unit.
            let remote = unsafe { &mut *d.remote() };
            let f = child.forest();
            let lexical_parent = f.record(child).live.parent.unwrap();
            debug_assert!(f.record(child).parent.is_none());
            f.retain(child);
            f.record_mut(child).parent = Some(lexical_parent);
            // The child's queued slots now lead to the destination root.
            remote.unite(parent.0, child.0);
            remote.enqueue_handover(child, unused, parent);
        }
    }

    fn merge_with_parent(&self) -> Payer {
        let payer = self.payer.get();
        let f = payer.forest();
        let child = f.find(payer);
        let original_parent = f.record(child).live.parent.unwrap();
        let unused = unsafe { (*child.local()).available };
        let (winner, loser) = f.merge(child, original_parent, unused);
        // SAFETY: Funding methods run on the owner Unit.
        unsafe { &mut *payer.domain().remote() }.unite(winner.0, loser.0);
        winner
    }

    /// Move a retained forwarding handle to its canonical record at a context switch.
    #[inline(always)]
    pub fn normalize(&self) {
        // SAFETY: Funding handles contain untagged slot pointers, unlike block words.
        if !self.payer.get().domain().compact()
            && unsafe { (*self.payer.get().links()).parent.is_some() }
        {
            self.normalize_merged();
        }
    }
    #[cold]
    fn normalize_merged(&self) {
        let canonical = self.payer.get().canonical();
        let f = self.payer.get().forest();
        f.retain(canonical);
        f.release(self.payer.get());
        self.payer.set(canonical);
    }
    #[inline(always)]
    pub fn raw_local(&self) -> *mut LimitRecord {
        self.payer.get().0.as_ptr().cast()
    }
    #[inline(always)]
    fn reserve_scope(&self, bytes: u64) -> Result<Live, Capacity> {
        // A reservation moves available bytes, not outstanding charges, and
        // transfers the parent's pin.
        self.debit_scope(bytes)?;
        let parent = self.payer.get();
        let source = unsafe { (*parent.links()).live };
        Ok(Live {
            owner: source.owner,
            inbox: source.inbox,
            capacity: bytes,
            parent: Some(parent),
        })
    }
    /// Debit `bytes` of room from the context's current limit (a scope site).
    #[inline(always)]
    fn debit_scope(&self, bytes: u64) -> Result<(), Capacity> {
        // Active contexts always hold a canonical record.
        let parent = self.payer.get();
        // SAFETY: the task exclusively owns this live canonical context record.
        let r = unsafe { &mut *self.raw_local() };
        #[cfg(any(feature = "unit-check", feature = "testing"))]
        let injected = parent.injected(AdmissionSite::Scope, Some(bytes), r.available);
        #[cfg(not(any(feature = "unit-check", feature = "testing")))]
        let injected = false;
        r.debit::<false>(Some(bytes), injected).map_err(|cap| {
            parent
                .domain()
                .operations
                .refused(cap.requested, cap.available)
        })?;
        #[cfg(feature = "prof")]
        parent.observe(r.available);
        #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
        parent.domain().operations.sample();
        Ok(())
    }
    #[inline(always)]
    pub fn enter(&mut self, bytes: u64) -> Result<(), Capacity> {
        let live = self.reserve_scope(bytes)?;
        // SAFETY: an active Funding handle is untagged and task-exclusive.
        let domain = unsafe { self.payer.get().0.as_ref().domain };
        // SAFETY: that same execution custody owns this domain's local table.
        let forest = unsafe { &mut *domain.as_ref().expanded().forest.get() };
        self.payer.set(forest.take(domain, live));
        Ok(())
    }
    #[inline(always)]
    pub fn reusable_slot(&self) -> Option<NonNull<Slot>> {
        let domain = self.payer.get().slot().domain;
        // SAFETY: the running owner has custody of its domain's free list.
        unsafe {
            if domain.as_ref().compact() {
                None
            } else {
                (*domain.as_ref().expanded().forest.get()).free
            }
        }
    }
    /// Pointer to this domain's expanded free-list head, for the inline
    /// reusable-slot fast path. Only called after entering a bound (so the
    /// domain is already expanded).
    #[cfg(not(any(
        feature = "prof",
        feature = "record",
        feature = "unit-check",
        feature = "testing",
        feature = "charge-observation"
    )))]
    #[inline(always)]
    pub(crate) fn fast_scope_ptr(&self) -> *mut u8 {
        // SAFETY: an active nested bound guarantees the domain is expanded.
        let exp = unsafe { self.payer.get().slot().domain.as_ref().expanded_unchecked() };
        exp.forest.get().cast()
    }
    /// # Safety
    /// `slot` is the unmodified head returned by `self.reusable_slot()`.
    #[inline(always)]
    pub unsafe fn enter_reused(&mut self, bytes: u64, slot: NonNull<Slot>) -> Result<(), Capacity> {
        self.debit_scope(bytes)?;
        let parent = self.payer.get();
        // SAFETY: `reusable_slot` proved the domain is already expanded, so
        // every slot (including `domain.first`) has its `SlotState` in `detail`.
        unsafe {
            let source = (*parent.links_expanded()).live;
            let live = Live {
                owner: source.owner,
                inbox: source.inbox,
                capacity: bytes,
                parent: Some(parent),
            };
            let domain = parent.slot().domain;
            let forest = &mut *domain.as_ref().expanded_unchecked().forest.get();
            forest.free = (*slot.as_ref().state_expanded().links.get()).next_free;
            self.payer.set(Forest::initialize(slot, live));
        }
        Ok(())
    }
    #[inline(always)]
    pub fn exit(&mut self) {
        // SAFETY: the active context pins its canonical record exclusively.
        let payer = self.payer.get();
        let links = unsafe { &*payer.links() };
        let (available, parent) = (unsafe { (*payer.local()).available }, links.live.parent);
        if (links.refs != 1 || available != links.live.capacity) && !self.withdraw_cells() {
            return self.exit_survivors();
        }
        // SAFETY: lexical parent identities are untagged, retained slot pointers
        // in the same expanded domain.
        if unsafe { (*parent.unwrap().links_expanded()).parent.is_some() } {
            return self.exit_forwarded_parent();
        }
        let unused = self.recycle_scope(parent.unwrap());
        // SAFETY: the parent edge's existing pin becomes this context's pin.
        unsafe {
            #[cfg(feature = "prof")]
            self.payer.get().observe((*self.raw_local()).available);
            (*self.raw_local()).available = (*self.raw_local()).available.wrapping_add(unused);
        }
    }

    /// The rank-zero one-survivor union has a fixed result: the lexical parent
    /// remains representative, so it can transfer the context pin without
    /// running the general rank/metadata machinery.
    #[cold]
    fn exit_rank_zero_survivor(&mut self, parent: Payer) -> bool {
        let child = self.payer.get();
        let f = child.forest();
        let child_record = f.record(child);
        let parent_record = f.record(parent);
        let child_parent = child_record.parent;
        let child_rank = child_record.rank;
        let child_refs = child_record.refs;
        let child_outstanding = unsafe { (*child.local()).outstanding };
        let child_owner = child_record.live.owner;
        let parent_parent = parent_record.parent;
        let parent_owner = parent_record.live.owner;
        let parent_rank = parent_record.rank;
        if child_parent.is_some()
            || child_rank != 0
            || child_refs != 1
            || child_outstanding == 0
            || parent_parent.is_some()
            || child_owner != crate::tasks::running::current_id()
            || parent_owner != crate::tasks::running::current_id()
        {
            return false;
        }
        let unused = unsafe { (*child.local()).available };
        unsafe {
            #[cfg(feature = "prof")]
            parent.observe((*parent.local()).available);
            (*parent.local()).available = (*parent.local()).available.wrapping_add(unused);
        }
        if parent_rank == 0 {
            f.record_mut(parent).rank += 1;
        }
        f.record_mut(child).parent = Some(parent);
        f.record_mut(child).refs = 0;
        f.record_mut(parent).refs += 1;
        // SAFETY: Funding methods run on the owner Unit.
        unsafe { &mut *child.domain().remote() }.unite(parent.0, child.0);
        self.payer.set(parent);
        true
    }
    #[inline(always)]
    fn recycle_scope(&mut self, parent: Payer) -> u64 {
        let old = self.payer.get();
        // SAFETY: the sole context pin and full room prove this record has no
        // survivors, and this nested scope belongs to an expanded domain.
        unsafe {
            let state = old.slot().state_expanded();
            let r = &mut *state.links.get();
            let unused = (*old.local()).available;
            let domain = old.0.as_ref().domain.as_ref();
            let f = &mut *domain.expanded_unchecked().forest.get();
            // `Forest::initialize` resets rank before the slot can be observed
            // again. Keeping this free-list path from writing it avoids one
            // redundant store on every empty-scope exit.
            r.live.inbox.as_ref().release(domain);
            r.live = Live::EMPTY;
            #[cfg(any(feature = "unit-check", feature = "testing"))]
            {
                r.occupied = false;
            }
            (&mut *state.children.get()).take();
            r.next_free = f.free;
            f.free = Some(old.0);
            self.payer.set(parent);
            unused
        }
    }
    #[cold]
    fn exit_forwarded_parent(&mut self) {
        // SAFETY: exit selected a live lexical scope whose retained parent merged.
        let parent = unsafe { (*self.payer.get().links()).live.parent.unwrap_unchecked() };
        let unused = self.recycle_scope(parent);
        self.normalize_merged();
        // SAFETY: normalization transferred the context's sole pin to the winner.
        unsafe {
            #[cfg(feature = "prof")]
            self.payer.get().observe((*self.raw_local()).available);
            (*self.raw_local()).available = (*self.raw_local()).available.wrapping_add(unused);
        }
    }
    #[cold]
    fn exit_survivors(&mut self) {
        // SAFETY: exit owns the canonical scope and its retained lexical parent.
        let parent = unsafe { (*self.payer.get().links()).live.parent.unwrap() };
        if self.exit_rank_zero_survivor(parent) {
            return;
        }
        self.exit_general();
    }
    fn exit_general(&mut self) {
        let old = self.payer.get();
        let winner = self.merge_with_parent();
        let f = old.forest();
        f.retain(winner);
        f.release(old);
        self.payer.set(winner);
    }
    #[cfg(feature = "unit-check")]
    pub fn scope_debug(&self) -> (usize, usize, usize, usize, u64) {
        let f = self.payer.get().forest();
        let mut occupied = 0;
        let mut forwarding = 0;
        let mut charged_slots = 0;
        let mut charged_bytes = 0u64;
        for slot in f.slots() {
            let payer = Payer(NonNull::from(slot));
            let record = f.record(payer);
            if !record.occupied {
                continue;
            }
            occupied += 1;
            forwarding += usize::from(record.parent.is_some());
            let outstanding = unsafe { (*payer.local()).outstanding };
            if outstanding != 0 {
                charged_slots += 1;
                charged_bytes += outstanding;
            }
        }
        (
            1 + f.slots.len(),
            occupied,
            forwarding,
            charged_slots,
            charged_bytes,
        )
    }
}
impl Clone for Funding {
    fn clone(&self) -> Self {
        let d = self.payer.get().domain();
        d.handles.set(d.handles.get() + 1);
        if !d.compact() {
            self.payer.get().forest().retain(self.payer.get());
        }
        Self {
            payer: Cell::new(self.payer.get()),
        }
    }
}
impl Drop for Funding {
    fn drop(&mut self) {
        let domain = self.payer.get().slot().domain;
        let d = self.payer.get().domain();
        d.handles.set(d.handles.get() - 1);
        if d.handles.get() != 0 {
            if !d.compact() {
                self.payer.get().forest().release(self.payer.get());
            }
            return;
        }
        if BOUND.get().is_some_and(|binding| binding.domain == domain) {
            Self::unbind();
        }
        let guard = d.retire.lock().unwrap();
        // SAFETY: the last handle holds the retirement lock.
        let batch = unsafe { d.mail.close() };
        if d.compact() {
            // The only possible target is this root. Retirement has no future task
            // event, and all pre-close posts are now owned by this thread.
            batch.fold(|refund| d.refund_root(refund.bytes));
            let empty = d.root_settled();
            drop(guard);
            if empty {
                unsafe { Domain::dispose(domain) };
            }
            return;
        }
        // SAFETY: the last handle's drop is the owner's final act on Remote.
        let remote = unsafe { &mut *d.remote() };
        Domain::fold_retired(remote, batch);
        let f = self.payer.get().forest();
        f.retired_bytes = f.outstanding();
        self.drain_locked(remote, true);
        self.payer.get().forest().release(self.payer.get());
        let empty =
            self.payer.get().forest().retired_bytes == 0 && self.payer.get().forest().zeros == 0;
        drop(guard);
        if empty {
            // SAFETY: the last handle and all charged values have been settled.
            unsafe {
                Domain::dispose(domain);
            }
        }
    }
}
