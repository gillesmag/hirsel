use super::*;
impl Payer {
    pub(super) fn inbox(self) -> NonNull<Inbox> {
        if self.domain().compact() {
            NonNull::from(&self.domain().inbox)
        } else {
            unsafe { (*self.links()).live.inbox }
        }
    }

    /// Use the slot that paid for the spawn, even after a handover.
    /// # Safety
    /// The running Unit owns this payer and the spawn reservation pins it.
    pub unsafe fn helper_pool(self) -> std::sync::Arc<DomainPool> {
        // SAFETY: only the owning Unit calls this while the spawn charge pins the slot.
        unsafe { &mut *self.slot().state().children.get() }
            .get_or_insert_with(Default::default)
            .clone()
    }
    pub fn operations(self) -> &'static dyn super::Operations {
        *self.domain().operations
    }

    #[inline(always)]
    pub(super) fn slot(self) -> &'static Slot {
        // SAFETY: a local handle, structural edge or outstanding bytes pin this slot.
        unsafe { &*self.0.as_ptr() }
    }
    #[inline(always)]
    pub(super) fn domain(self) -> &'static Domain {
        // SAFETY: every occupied slot pins its table's domain.
        unsafe { self.slot().domain.as_ref() }
    }
    #[inline(always)]
    #[allow(clippy::mut_from_ref)] // Live access is sequenced; retired access holds the mailbox.
    pub(super) fn forest(self) -> &'static mut Forest {
        // SAFETY: callers hold the commit, or the retired mailbox mutex.
        unsafe { &mut *self.domain().expanded().forest.get() }
    }
    #[inline(always)]
    pub fn record(self) -> NonNull<LimitRecord> {
        self.0.cast()
    }
    #[inline(always)]
    pub fn record_pointer(self) -> *mut LimitRecord {
        self.record().as_ptr()
    }
    /// # Safety
    /// The complete slot remains live through every use of the returned payer.
    pub unsafe fn from_current(pointer: *mut LimitRecord) -> Self {
        // SAFETY: Slot is repr(C), with the local record at offset zero. Context
        // refreshes this pointer at each limit/finalizer transition.
        Self(unsafe { NonNull::new_unchecked(pointer.cast()) })
    }
    #[inline(always)]
    pub(super) fn local(self) -> *mut LimitRecord {
        self.0.as_ptr().cast()
    }
    #[cfg(feature = "prof")]
    pub(super) fn observe(self, available: u64) {
        self.domain()
            .operations
            .slot(self.local().addr(), available);
    }
    #[inline(always)]
    pub(super) fn links(self) -> *mut Links {
        self.slot().state().links.get()
    }
    /// # Safety
    /// This payer's domain is already expanded.
    #[inline(always)]
    pub(super) unsafe fn links_expanded(self) -> *mut Links {
        unsafe { self.slot().state_expanded().links.get() }
    }
    #[inline(always)]
    pub fn canonical(self) -> Self {
        if self.domain().compact() {
            return self;
        }
        // SAFETY: local task exclusively owns the local record fields.
        if unsafe { (*self.links()).parent.is_none() } {
            self
        } else {
            self.forest().find(self)
        }
    }
    pub(super) fn root(self) -> Self {
        if self.domain().compact() {
            return self;
        }
        self.forest().root(self)
    }

    /// Whether both payers belong to one unit's limit table.
    pub fn same_domain(self, other: Payer) -> bool {
        std::ptr::eq(self.domain(), other.domain())
    }

    /// The helper reads this after all of its tasks have ended.
    pub fn run_owned(self) -> u64 {
        self.domain().run_owned.load(Ordering::Relaxed)
    }

    pub fn pin_zero(self) {
        if self.domain().compact() {
            let zeros = &self.domain().zeros;
            zeros.set(zeros.get() + 1);
            return;
        }
        let f = self.forest();
        f.retain(self);
        f.zeros += 1;
    }
    #[inline(always)]
    pub fn refund(self, bytes: u64) {
        if bytes != 0 {
            self.settle(bytes);
        }
    }
    /// A pointer match proves this is the canonical current record. The slow
    /// path follows unions.
    #[inline(always)]
    pub fn settle_in(self, current: *mut LimitRecord, bytes: u64) {
        if bytes != 0 && self.0.as_ptr().cast::<LimitRecord>() == current {
            // SAFETY: current is canonical and task-exclusive; this block's
            // outstanding bytes prevent reuse of its stored payer slot.
            unsafe {
                let r = &mut *self.local();
                #[cfg(feature = "prof")]
                self.observe(r.available);
                r.refund_block(bytes);
            }
        } else {
            self.settle(bytes);
        }
    }
    /// A model unit's refund (units_ledger). A model unit's table is
    /// touched only by the unit running on it (its helpers run one at a time
    /// with it, in the checker), so it takes no commit and credits the
    /// payer's root at once. Never zero bytes: a zero-byte charge holds no pin.
    #[inline]
    pub fn unit_refund(self, bytes: u64) {
        debug_assert!(bytes != 0, "a zero-byte unit refund");
        if self.domain().compact() {
            return self.domain().refund_root(bytes);
        }
        // SAFETY: as above; a root that keeps a pin or other bytes is
        // credited in place, as `refund_rooted` does with `root == id`.
        unsafe {
            let links = &*self.links();
            let r = &mut *self.local();
            if links.parent.is_none() && (links.refs != 0 || r.outstanding != bytes) {
                #[cfg(feature = "prof")]
                self.observe(r.available);
                r.refund_block(bytes);
                return;
            }
        }
        let f = self.forest();
        let root = f.find(self);
        f.refund_rooted(self, root, bytes);
    }
    /// A record's (used, capacity): what its live limit has handed out.
    pub fn usage(self) -> (u64, u64) {
        if self.domain().compact() {
            let capacity = self.domain().initial_capacity();
            return (capacity - unsafe { (*self.local()).available }, capacity);
        }
        let p = self.canonical();
        // SAFETY: the caller's handle or outstanding bytes pin this record.
        unsafe {
            let capacity = (*p.links()).live.capacity;
            (capacity - (*p.local()).available, capacity)
        }
    }
    /// Connection charges settle in their owning unit at the release or take.
    pub fn settle_at_unit(self, bytes: u64) {
        let domain = self.domain();
        if domain.owner == crate::unit::funding_owner() && domain.handles.get() != 0 {
            if domain.compact() {
                domain.refund_root(bytes);
            } else {
                self.forest().refund(self, bytes);
            }
        } else {
            self.settle(bytes);
        }
    }

    /// `settle`, for a counted charge's release (recording.md, "Charges
    /// released by a run-wide count"): a post from another unit marks its
    /// refund `TAKE` counted.
    #[cfg(feature = "record")]
    pub fn settle_counted(self, bytes: u64) {
        let d = self.domain();
        let local = BOUND
            .get()
            .is_some_and(|binding| binding.domain == self.slot().domain)
            || d.owner == crate::unit::funding_owner();
        if local && d.handles.get() != 0 {
            self.settle(bytes);
        } else {
            self.remote_refund_counted(bytes);
        }
    }

    #[inline]
    pub fn settle(self, bytes: u64) {
        let d = self.domain();
        let local = BOUND
            .get()
            .is_some_and(|binding| binding.domain == self.slot().domain)
            || d.owner == crate::unit::funding_owner();
        if local && d.handles.get() != 0 {
            if d.compact() && d.inbox.owner() == crate::tasks::running::current_id() {
                return d.refund_root(bytes);
            }
            let mut root = self.root();
            // SAFETY: scheduler execution serializes reads of live routing.
            let mut live = unsafe { (*root.links()).live };
            if bytes != 0 && live.owner != crate::tasks::running::current_id() {
                #[cfg(feature = "record")]
                self.domain().operations.before_commit();
                root = self.root();
                // SAFETY: an outstanding charge pins the current route.
                live = unsafe { (*root.links()).live };
            }
            if live.owner != crate::tasks::running::current_id() {
                // SAFETY: a bound or owning caller runs on the owner Unit.
                let publish = || unsafe { &mut *d.remote() }.enqueue(self, bytes, Some(root));
                if bytes == 0 {
                    publish();
                } else {
                    d.operations.record_refund(live.owner, bytes);
                    publish();
                    d.operations.poll_after_refund();
                }
                return;
            }
            let root = self.canonical();
            // SAFETY: this task owns the table; outstanding stays on its original slot.
            let link = unsafe { &*self.links() };
            if bytes != 0 && link.parent.is_none() && link.refs != 0 {
                let r = unsafe { &mut *self.local() };
                #[cfg(feature = "prof")]
                self.observe(r.available);
                r.refund_block(bytes);
            } else {
                self.forest().refund_rooted(self, root, bytes);
            }
        } else {
            self.remote_refund(bytes);
        }
    }

    pub fn prepaid(self, bytes: u64) -> Funding {
        let parent = self.canonical();
        let f = self.forest();
        // SAFETY: this reservation draws from the payer's current owner.
        unsafe { (*parent.local()).outstanding -= bytes };
        f.retain(parent);
        let live = f.record(parent).live;
        let payer = f.take(
            self.slot().domain,
            Live {
                capacity: bytes,
                parent: Some(parent),
                ..live
            },
        );
        self.domain().handles.set(self.domain().handles.get() + 1);
        Funding {
            payer: Cell::new(payer),
        }
    }
}
