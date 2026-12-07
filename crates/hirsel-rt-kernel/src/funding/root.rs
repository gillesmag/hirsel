//! A Unit keeps the root debit and its mailbox in one stable allocation.
//! Nested scopes add their routing state without moving any published payer.
use super::*;

#[repr(C)]
pub(super) struct FullSlot {
    pub(super) slot: Slot,
    state: SlotState,
}

impl FullSlot {
    pub(super) unsafe fn bind(full: NonNull<Self>) -> NonNull<Slot> {
        // SAFETY: slot and state are pinned together through final retirement.
        let full = unsafe { full.as_ref() };
        full.slot.detail.set(SlotDetail {
            state: NonNull::from(&full.state),
        });
        NonNull::from(&full.slot)
    }

    pub(super) fn vacant(domain: NonNull<Domain>, id: usize) -> Self {
        Self {
            slot: Slot::new(domain, 0),
            state: SlotState::vacant(id),
        }
    }
}

impl SlotState {
    pub(super) fn vacant(_id: usize) -> Self {
        Self {
            children: Default::default(),
            links: UnsafeCell::new(Links {
                live: Live::EMPTY,
                refs: 1,
                parent: None,
                next_free: None,
                rank: 0,
                #[cfg(any(feature = "unit-check", feature = "testing"))]
                occupied: false,
                #[cfg(feature = "record")]
                ordinal: 0,
            }),
            pending: AtomicU64::new(0),
            pending_zeros: AtomicUsize::new(0),
            next_pending: UnsafeCell::new(None),
            queue: UnsafeCell::new(Queue::EMPTY),
            handover: Cell::new(None),
            #[cfg(feature = "unit-check")]
            id: _id,
        }
    }
}

impl Slot {
    fn new(domain: NonNull<Domain>, capacity: u64) -> Self {
        Self {
            local: UnsafeCell::new(LimitRecord {
                available: capacity,
                outstanding: 0,
            }),
            domain,
            detail: Cell::new(SlotDetail { capacity }),
        }
    }

    /// Called under this Unit's custody or the closed mailbox's retirement lock.
    #[inline(always)]
    pub(super) fn state(&self) -> &SlotState {
        let domain = unsafe { self.domain.as_ref() };
        if domain.compact() {
            &domain.expanded().first
        } else {
            // SAFETY: bind (or expand for domain.first) installed this pointer.
            unsafe { self.detail.get().state.as_ref() }
        }
    }

    /// # Safety
    /// This slot's domain is already expanded, so `detail.state` is installed
    /// even for `domain.first`.
    #[inline(always)]
    pub(super) unsafe fn state_expanded(&self) -> &SlotState {
        unsafe { self.detail.get().state.as_ref() }
    }
}

#[repr(C)]
pub(super) struct Expanded {
    pub(super) forest: UnsafeCell<Forest>,
    pub(super) remote: UnsafeCell<Remote>,
    first: SlotState,
    pub(super) reap_inboxes: Cell<Option<NonNull<Inbox>>>,
    #[cfg(feature = "record")]
    pub(super) made: Cell<u64>,
}

// Rust's pthread-backed mutex includes a poison flag in unwind std builds.
// That flag moves the embedded payer slot to the next 32-byte boundary.
// Inspect the linked std layout: a runtime built with panic=abort can still
// use a prebuilt std whose mutex supports unwinding.
#[cfg(target_pointer_width = "64")]
const DOMAIN_SIZE: usize = match (size_of::<Mutex<()>>(), align_of::<Mutex<()>>()) {
    (4, 4) | (8, 4) | (8, 8) => 160,
    (16, 8) => 192,
    _ => panic!("unexpected retirement mutex layout"),
};

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Domain>() == DOMAIN_SIZE);

const _: () = {
    assert!(std::mem::offset_of!(Funding, payer) == 0);
    assert!(size_of::<Funding>() == size_of::<*mut Slot>());
    assert!(std::mem::offset_of!(Slot, local) == abi_layout::LIMIT_AVAILABLE);
    assert!(std::mem::offset_of!(Slot, domain) == abi_layout::SLOT_DOMAIN);
    assert!(std::mem::offset_of!(Slot, detail) == abi_layout::SLOT_STATE);
    assert!(std::mem::offset_of!(Domain, pending) == abi_layout::DOMAIN_PENDING);
    assert!(std::mem::offset_of!(Forest, free) == abi_layout::LIMIT_FAST_FREE);
    assert!(std::mem::offset_of!(SlotState, children) == abi_layout::SLOT_STATE_CHILDREN);
    assert!(
        std::mem::offset_of!(SlotState, links)
            + std::mem::offset_of!(Links, live)
            + std::mem::offset_of!(Live, owner)
            == abi_layout::SLOT_STATE_OWNER
    );
    assert!(
        std::mem::offset_of!(SlotState, links)
            + std::mem::offset_of!(Links, live)
            + std::mem::offset_of!(Live, capacity)
            == abi_layout::SLOT_STATE_CAPACITY
    );
    assert!(
        std::mem::offset_of!(SlotState, links)
            + std::mem::offset_of!(Links, live)
            + std::mem::offset_of!(Live, parent)
            == abi_layout::SLOT_STATE_LIVE_PARENT
    );
    assert!(
        std::mem::offset_of!(SlotState, links)
            + std::mem::offset_of!(Links, live)
            + std::mem::offset_of!(Live, inbox)
            == abi_layout::SLOT_STATE_INBOX
    );
    assert!(
        std::mem::offset_of!(SlotState, links) + std::mem::offset_of!(Links, refs)
            == abi_layout::SLOT_STATE_REFS
    );
    assert!(
        std::mem::offset_of!(SlotState, links) + std::mem::offset_of!(Links, parent)
            == abi_layout::SLOT_STATE_PARENT
    );
    assert!(
        std::mem::offset_of!(SlotState, links) + std::mem::offset_of!(Links, next_free)
            == abi_layout::SLOT_STATE_NEXT_FREE
    );
    assert!(
        std::mem::offset_of!(SlotState, links) + std::mem::offset_of!(Links, rank)
            == abi_layout::SLOT_STATE_RANK
    );
    assert!(std::mem::offset_of!(Inbox, references) == abi_layout::INBOX_REFERENCES);
};

impl Domain {
    pub(super) fn initial_capacity(&self) -> u64 {
        // SAFETY: every caller reads this before expansion replaces the root's
        // capacity with a state pointer.
        unsafe { (*self.first.get()).detail.get().capacity }
    }

    /// Only the Unit owner reads the expansion pointer while live. Foreign
    /// posters use the immutable domain address, mailbox and pending flag.
    #[inline(always)]
    pub(super) fn compact(&self) -> bool {
        self.extra.get().is_none()
    }

    #[inline(always)]
    pub(super) fn expanded(&self) -> &Expanded {
        self.extra
            .get()
            .map(Box::as_ref)
            .unwrap_or_else(|| self.expand())
    }

    /// # Safety
    /// The domain is already expanded (`!self.compact()`).
    #[inline(always)]
    pub(super) unsafe fn expanded_unchecked(&self) -> &Expanded {
        debug_assert!(self.extra.get().is_some());
        unsafe { self.extra.get().unwrap_unchecked() }
    }

    #[cold]
    fn expand(&self) -> &Expanded {
        #[expect(clippy::unwrap_used, reason = "a domain's first slot is non-null")]
        let root = NonNull::new(self.first.get()).unwrap();
        let first = SlotState::vacant(0);
        // With one root, only handles and zero charges hold structural pins.
        // Every nested record expands before it can add an edge or a queue link.
        unsafe {
            let links = &mut *first.links.get();
            links.refs = self.handles.get() + self.zeros.get();
            links.live = Live {
                owner: self.inbox.owner(),
                capacity: self.initial_capacity(),
                parent: None,
                inbox: NonNull::from(&self.inbox),
            };
            #[cfg(any(feature = "unit-check", feature = "testing"))]
            {
                links.occupied = true;
            }
            let boxed = Box::new(Expanded {
                forest: UnsafeCell::new(Forest {
                    free: None,
                    first: root,
                    slots: Default::default(),
                    retired_bytes: 0,
                    zeros: self.zeros.get(),
                    #[cfg(any(feature = "unit-check", feature = "testing"))]
                    attempts: 0,
                    #[cfg(any(feature = "unit-check", feature = "testing"))]
                    fail: None,
                    #[cfg(feature = "testing")]
                    sweep: None,
                }),
                remote: UnsafeCell::new(Remote::with_root(&self.inbox)),
                first,
                reap_inboxes: Cell::new(None),
                #[cfg(feature = "record")]
                made: Cell::new(1),
            });
            // Install the box before taking a pointer into it. Expansion and
            // published slot state are both under the same exclusive custody.
            let expanded = self.extra.get_or_init(|| boxed);
            (*self.first.get()).detail.set(SlotDetail {
                state: NonNull::from(&expanded.first),
            });
            expanded
        }
    }

    pub(super) fn new(
        capacity: u64,
        operations: &'static &'static dyn Operations,
        release_pool_slot: Option<unsafe fn(NonNull<Domain>)>,
    ) -> Self {
        Self {
            pending: AtomicBool::new(false),
            retire: Mutex::new(()),
            operations,
            owner: crate::unit::funding_owner(),
            handles: Cell::new(1),
            zeros: Cell::new(0),
            run_owned: AtomicU64::new(0),
            mail: Mailbox::default(),
            extra: std::cell::OnceCell::new(),
            release_pool_slot,
            inbox: Inbox::new(crate::tasks::running::current_id(), 1, false),
            first: UnsafeCell::new(Slot::new(NonNull::dangling(), capacity)),
        }
    }

    /// # Safety
    /// The domain is freshly initialized in storage pinned through its last refund.
    pub(super) unsafe fn publish(domain: NonNull<Domain>) -> Funding {
        // SAFETY: install the back pointer in final storage before publication.
        unsafe {
            let first = domain.as_ref().first.get();
            (*first).domain = domain;
            Funding {
                payer: Cell::new(Payer(NonNull::new_unchecked(first))),
            }
        }
    }

    /// The last handle and every charge, zero pin and poster have retired.
    pub(super) unsafe fn dispose(domain: NonNull<Domain>) {
        unsafe {
            if let Some(release) = domain.as_ref().release_pool_slot {
                release(domain);
            } else {
                drop(Box::from_raw(domain.as_ptr()));
            }
        }
    }
}

impl Domain {
    // The single live task or the holder of the retirement mutex owns this balance.
    pub(super) fn refund_root(&self, bytes: u64) {
        if bytes == 0 {
            self.zeros.set(self.zeros.get() - 1);
        } else {
            unsafe {
                let local = &mut *(*self.first.get()).local.get();
                #[cfg(feature = "prof")]
                Payer(NonNull::new_unchecked(self.first.get())).observe(local.available);
                local.refund_block(bytes);
            }
        }
    }

    pub(super) fn root_settled(&self) -> bool {
        self.zeros.get() == 0 && unsafe { (*(*self.first.get()).local.get()).outstanding == 0 }
    }
}
