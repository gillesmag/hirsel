//! Owner inboxes list the payer roots that have dirty slots, and each root
//! keeps its own dirty-slot list. Links are prepaid in Slot. Only the domain's
//! own Unit touches Remote (one worker runs a Unit at a time); another Unit's
//! refunds arrive as `Post`s on the domain's mailbox, which that Unit folds in.
//!
//! Routing invariant: every queued slot that is not unassigned is on the list
//! of its current union-find root, and a root's list is nonempty exactly when
//! the root is linked on one inbox, its live inbox. A root that changes inbox
//! (`relink`) or a union (`unite`) therefore moves whole lists in O(1), and
//! never walks another root's slots.
use super::{Domain, Forest, Funding, Payer, Slot};
use crate::mailbox::{Batch, Refund};
use std::{
    cell::{Cell, UnsafeCell},
    collections::HashMap,
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
};

/// A record's dirty-slot list and its link in an inbox's root list. Only
/// the owner's Remote reads or writes it, and only on a union-find root's record
/// is it nonempty.
#[derive(Clone, Copy)]
pub(super) struct Queue {
    head: Option<NonNull<Slot>>,
    tail: Option<NonNull<Slot>>,
    /// The inbox whose root list holds this record; Some exactly when head is.
    inbox: Option<NonNull<Inbox>>,
    prev: Option<NonNull<Slot>>,
    next: Option<NonNull<Slot>>,
}
impl Queue {
    pub(super) const EMPTY: Self = Self {
        head: None,
        tail: None,
        inbox: None,
        prev: None,
        next: None,
    };
    pub(super) fn is_empty(&self) -> bool {
        self.head.is_none()
    }
    #[cfg(feature = "unit-check")]
    pub(super) fn debug_state(&self) -> (Option<usize>, Option<usize>, Option<u64>, Option<usize>) {
        let id = |p: Option<NonNull<Slot>>| p.map(|p| unsafe { p.as_ref().state().id });
        (
            id(self.head),
            id(self.tail),
            self.inbox.map(|p| unsafe { p.as_ref().owner }),
            id(self.next),
        )
    }
}

#[repr(C)]
pub(super) struct Inbox {
    pub(super) references: Cell<usize>,
    owner: u64,
    next_reap: Cell<Option<NonNull<Inbox>>>,
    // Only the owner's Remote reads or writes the root list.
    head: UnsafeCell<Option<NonNull<Slot>>>,
    reaping: Cell<bool>,
    pending: AtomicBool,
}
#[cfg(feature = "unit-check")]
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct InboxSnapshot {
    owner: u64,
    references: usize,
    reaping: bool,
    pending: bool,
    head: Option<usize>,
    next_reap: Option<u64>,
}
impl Inbox {
    pub(super) fn new(owner: u64, references: usize, pending: bool) -> Self {
        Self {
            owner,
            references: Cell::new(references),
            reaping: Cell::new(false),
            next_reap: Cell::new(None),
            pending: AtomicBool::new(pending),
            head: UnsafeCell::new(None),
        }
    }
    pub(super) fn owner(&self) -> u64 {
        self.owner
    }

    // Only the table lease changes these counts: one per initialized live record
    // (including forwarding records) and one for the domain's bound inbox cache.
    #[cfg(feature = "unit-check")]
    pub(super) fn debug_state(&self) -> InboxSnapshot {
        InboxSnapshot {
            owner: self.owner,
            references: self.references.get(),
            reaping: self.reaping.get(),
            pending: self.pending(),
            head: unsafe { (*self.head.get()).map(|p| p.as_ref().state().id) },
            next_reap: self.next_reap.get().map(|p| unsafe { p.as_ref().owner }),
        }
    }
    #[inline(always)]
    pub(super) fn retain(&self) {
        self.references.set(self.references.get().wrapping_add(1));
    }
    #[inline(always)]
    pub(super) fn release(&self, domain: &Domain) {
        let left = self.references.get().wrapping_sub(1);
        self.references.set(left);
        if left == 0 {
            self.schedule(domain);
        }
    }
    #[cold]
    fn schedule(&self, domain: &Domain) {
        if !domain.compact() && !self.reaping.replace(true) {
            self.next_reap.set(
                domain
                    .expanded()
                    .reap_inboxes
                    .replace(Some(NonNull::from(self))),
            );
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }
    fn notify(&self) {
        if !self.pending.load(Ordering::Relaxed) {
            self.pending.store(true, Ordering::Release);
        }
    }
    fn clear(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

type Inboxes = HashMap<u64, Box<Inbox>, foldhash::fast::RandomState>;

#[derive(Clone, Copy)]
pub(super) struct Handover {
    unused: u64,
    settle: fn(&mut Forest, &mut Remote, Payer, u64),
}

fn settle_handover(forest: &mut Forest, remote: &mut Remote, payer: Payer, unused: u64) {
    #[expect(clippy::unwrap_used, reason = "a handed-over scope keeps its parent")]
    let original_parent = forest.record_mut(payer).parent.take().unwrap();
    let (winner, loser) = forest.merge(payer, original_parent, unused);
    remote.unite(winner.0, loser.0);
    forest.release(payer);
}

pub(super) struct Remote {
    root_inbox: Option<NonNull<Inbox>>,
    inboxes: Inboxes,
    // Folded mailbox posts wait here, unrouted, until the next owner event
    // routes them under the scheduler's table lease.
    unassigned: Option<NonNull<Slot>>,
    queued: usize,
    #[cfg(feature = "record")]
    retirements: HashMap<NonNull<Slot>, Vec<crate::recording::Retirement>>,
    /// Folded posts from other recorded units, in posting order: each one's
    /// payer, bytes, poster and whether it releases a counted charge, for
    /// their refund `TAKE`s.
    #[cfg(feature = "record")]
    taken: Vec<(Payer, u64, usize, bool)>,
    #[cfg(feature = "record")]
    replay: crate::recording::Refunds,
}
impl Remote {
    pub(super) fn with_root(root: &Inbox) -> Self {
        Self {
            root_inbox: Some(NonNull::from(root)),
            inboxes: Inboxes::default(),
            unassigned: None,
            queued: 0,
            #[cfg(feature = "record")]
            retirements: HashMap::default(),
            #[cfg(feature = "record")]
            taken: Vec::new(),
            #[cfg(feature = "record")]
            replay: Default::default(),
        }
    }
    fn root_inbox(&self) -> Option<&Inbox> {
        // SAFETY: the Domain owns the initial inbox through this router's lifetime.
        self.root_inbox.map(|inbox| unsafe { inbox.as_ref() })
    }

    fn get_inbox(&self, owner: u64) -> Option<&Inbox> {
        self.root_inbox()
            .filter(|root| root.owner == owner)
            .or_else(|| self.inboxes.get(&owner).map(Box::as_ref))
    }

    fn inboxes(&self) -> impl Iterator<Item = &Inbox> {
        self.root_inbox()
            .into_iter()
            .chain(self.inboxes.values().map(Box::as_ref))
    }

    pub(super) fn inbox(&mut self, owner: u64) -> NonNull<Inbox> {
        if let Some(root) = self.root_inbox().filter(|root| root.owner == owner) {
            return NonNull::from(root);
        }
        let inbox = self
            .inboxes
            .entry(owner)
            .or_insert_with(|| Box::new(Inbox::new(owner, 0, self.unassigned.is_some())));
        NonNull::from(inbox.as_ref())
    }
    // Called only by the owner, with the local table lease. Mailbox posters
    // never inspect the task-local reference counts or reap list.
    pub(super) fn reap(&mut self, domain: &Domain) {
        let mut head = domain.expanded().reap_inboxes.take();
        while let Some(inbox) = head {
            // SAFETY: the map retains each scheduled inbox through this lock turn.
            let inbox = unsafe { inbox.as_ref() };
            head = inbox.next_reap.take();
            inbox.reaping.set(false);
            if inbox.references.get() == 0 {
                if self.root_inbox == Some(NonNull::from(inbox)) {
                    self.root_inbox = None;
                } else {
                    self.inboxes.remove(&inbox.owner);
                }
            }
        }
    }
    #[cfg(feature = "unit-check")]
    pub(super) fn inbox_count(&self) -> usize {
        self.inboxes.len() + usize::from(self.root_inbox.is_some())
    }
    #[cfg(feature = "unit-check")]
    pub(super) fn debug_state(&self) -> (usize, Option<usize>, Vec<InboxSnapshot>) {
        let mut inboxes: Vec<_> = self.inboxes().map(Inbox::debug_state).collect();
        inboxes.sort();
        (
            self.queued,
            unsafe { self.unassigned.map(|p| p.as_ref().state().id) },
            inboxes,
        )
    }
    pub(super) fn pending(&self) -> bool {
        self.queued != 0
    }
    /// The record's queue, under the same single-consumer invariant as
    /// `Domain::remote`: only the owner Unit, or `Funding::drop` under `retire`
    /// once `posters` is zero, dereferences it. Each site takes one `&mut` for
    /// a scope that ends before any other `&mut` to the same queue begins,
    /// including the ones `link` and `unlink` take.
    /// # Safety
    /// The record is live.
    unsafe fn queue_of(record: NonNull<Slot>) -> *mut Queue {
        unsafe { record.as_ref().state().queue.get() }
    }
    /// The live inbox of a union-find root.
    fn live_inbox(root: NonNull<Slot>) -> NonNull<Inbox> {
        // SAFETY: the owner Unit owns routing; a queued root is pinned.
        unsafe { (*root.as_ref().state().links.get()).live.inbox }
    }
    fn link(root: NonNull<Slot>, inbox: NonNull<Inbox>) {
        // SAFETY: owner Unit; the root is unlinked and its list nonempty.
        unsafe {
            debug_assert!({
                let q = &*Self::queue_of(root);
                q.inbox.is_none() && q.head.is_some()
            });
            let first = (*inbox.as_ref().head.get()).replace(root);
            if let Some(first) = first {
                (*Self::queue_of(first)).prev = Some(root);
            }
            let q = &mut *Self::queue_of(root);
            q.next = first;
            q.prev = None;
            q.inbox = Some(inbox);
            inbox.as_ref().notify();
        }
    }
    #[expect(clippy::unwrap_used, reason = "a linked root has an inbox")]
    fn unlink(root: NonNull<Slot>) -> NonNull<Inbox> {
        // SAFETY: owner Unit; the root is linked on q.inbox.
        unsafe {
            let (inbox, prev, next) = {
                let q = &mut *Self::queue_of(root);
                (q.inbox.take().unwrap(), q.prev.take(), q.next.take())
            };
            match prev {
                Some(prev) => (*Self::queue_of(prev)).next = next,
                None => *inbox.as_ref().head.get() = next,
            }
            if let Some(next) = next {
                (*Self::queue_of(next)).prev = prev;
            }
            inbox
        }
    }
    /// Queue a clean slot on its root's list, linking the root on its live
    /// inbox if the list was empty.
    fn push(root: NonNull<Slot>, slot: NonNull<Slot>) {
        // SAFETY: owner Unit; each dirty slot has one list link.
        unsafe {
            let linked = {
                let q = &mut *Self::queue_of(root);
                *slot.as_ref().state().next_pending.get() = q.head;
                if q.head.replace(slot).is_none() {
                    q.tail = Some(slot);
                    None
                } else {
                    q.inbox
                }
            };
            match linked {
                Some(inbox) => inbox.as_ref().notify(),
                None => Self::link(root, Self::live_inbox(root)),
            }
        }
    }
    pub(super) fn enqueue(&mut self, payer: Payer, bytes: u64, root: Option<Payer>) {
        let queued_now = self.queue(payer, root);
        let state = payer.slot().state();
        if bytes != 0 {
            state.pending.set(state.pending.get().wrapping_add(bytes));
        } else {
            state
                .pending_zeros
                .set(state.pending_zeros.get().wrapping_add(1));
        }
        if !queued_now || root.is_none() {
            self.notify(payer, root);
        } else {
            let domain = payer.domain();
            if !domain.pending.load(Ordering::Relaxed) {
                domain.pending.store(true, Ordering::Release);
            }
        }
    }

    pub(super) fn enqueue_handover(&mut self, payer: Payer, unused: u64, root: Payer) {
        let queued_now = self.queue(payer, Some(root));
        payer.slot().state().handover.set(Some(Handover {
            unused,
            settle: settle_handover,
        }));
        if !queued_now {
            self.notify(payer, Some(root));
        } else {
            let domain = payer.domain();
            if !domain.pending.load(Ordering::Relaxed) {
                domain.pending.store(true, Ordering::Release);
            }
        }
    }

    fn queue(&mut self, payer: Payer, root: Option<Payer>) -> bool {
        let slot = payer.slot();
        let state = slot.state();
        if state.pending.get() == 0
            && state.handover.get().is_none()
            && state.pending_zeros.get() == 0
        {
            let pointer = NonNull::from(slot);
            self.queued += 1;
            if let Some(root) = root {
                Self::push(root.0, pointer);
            } else {
                // SAFETY: owner Unit owns this slot's unpublished list link.
                unsafe { *state.next_pending.get() = self.unassigned };
                self.unassigned = Some(pointer);
            }
            true
        } else {
            false
        }
    }

    fn notify(&self, payer: Payer, root: Option<Payer>) {
        if let Some(root) = root {
            // SAFETY: live limit metadata retains this domain-owned inbox.
            unsafe { Self::live_inbox(root.0).as_ref().notify() };
        } else {
            for inbox in self.inboxes() {
                inbox.notify();
            }
        }
        let domain = payer.domain();
        if !domain.pending.load(Ordering::Relaxed) {
            domain.pending.store(true, Ordering::Release);
        }
    }
    pub(super) fn route_unassigned(&mut self) {
        let mut head = self.unassigned.take();
        while let Some(slot) = head {
            // SAFETY: queued charges/zero pins retain the slot; the caller has
            // the table lease on the owner Unit for links and canonicalization.
            unsafe {
                head = *slot.as_ref().state().next_pending.get();
                Self::push(Payer(slot).root().0, slot);
            }
        }
    }
    /// Move a root's list to its live inbox after `task_owner` replaced it.
    /// Only this root's queued slots move; the old inbox keeps every other
    /// root's list and loses its notification once it has none.
    pub(super) fn relink(&mut self, root: NonNull<Slot>, old: NonNull<Inbox>) {
        self.route_unassigned();
        self.follow(root);
        self.vacate(old);
    }
    /// Lower an inbox's notification once it lists no root and no unassigned
    /// entry can still route to it, so its owner sees no stale post.
    fn vacate(&self, inbox: NonNull<Inbox>) {
        // SAFETY: the map retains the inbox until the next reap; owner Unit.
        unsafe {
            if (*inbox.as_ref().head.get()).is_none() && self.unassigned.is_none() {
                inbox.as_ref().clear();
            }
        }
    }
    /// Put a root's nonempty list on its live inbox.
    fn follow(&self, root: NonNull<Slot>) {
        let target = Self::live_inbox(root);
        // SAFETY: owner Unit owns the root's queue.
        let linked = unsafe { (*Self::queue_of(root)).inbox };
        if linked.is_some_and(|inbox| inbox != target) {
            let old = Self::unlink(root);
            Self::link(root, target);
            self.vacate(old);
        }
    }
    /// After a union made `loser` a child of `winner`, give the winner the
    /// loser's queued slots and put the joined list on the winner's live
    /// inbox (a union can replace the winner's live record). The winner is
    /// now the record of the loser's limit, so it also keys that limit's
    /// provide cells (MEM-24).
    #[expect(clippy::unwrap_used, reason = "a headed queue has tail and inbox")]
    pub(super) fn unite(&mut self, winner: NonNull<Slot>, loser: NonNull<Slot>) {
        // SAFETY: `unite` runs on an expanded domain; both slots have initialized `SlotState`.
        if unsafe { loser.as_ref().state_expanded().has_cells.replace(false) } {
            unsafe { winner.as_ref().state_expanded().has_cells.set(true) };
            crate::cell::rekey_limit(loser.as_ptr().addr(), winner.as_ptr().addr());
        }
        self.follow(winner);
        // SAFETY: owner Unit owns both queues; the loser is no longer a root.
        unsafe {
            let (head, tail) = {
                let l = &mut *Self::queue_of(loser);
                let Some(head) = l.head.take() else {
                    return;
                };
                (head, l.tail.take().unwrap())
            };
            let old = Self::unlink(loser);
            let linked = {
                let w = &mut *Self::queue_of(winner);
                let linked = w.tail.is_some().then(|| w.inbox.unwrap());
                match w.tail {
                    Some(last) => *last.as_ref().state().next_pending.get() = Some(head),
                    None => w.head = Some(head),
                }
                w.tail = Some(tail);
                linked
            };
            match linked {
                Some(inbox) => inbox.as_ref().notify(),
                None => Self::link(winner, Self::live_inbox(winner)),
            }
            self.vacate(old);
        }
    }
    pub(super) fn pop(&mut self, owner: Option<u64>) -> Option<NonNull<Slot>> {
        let inbox = match owner {
            Some(owner) => self.get_inbox(owner)?,
            None => self.inboxes().find(|inbox| {
                // SAFETY: the caller runs on the owner Unit; only it mutates queue links.
                unsafe { (*inbox.head.get()).is_some() }
            })?,
        };
        // SAFETY: the owner Unit owns links; clearing the last root also
        // clears its owner's notification.
        unsafe {
            let Some(root) = *inbox.head.get() else {
                inbox.clear();
                return None;
            };
            let (slot, emptied) = {
                let q = &mut *Self::queue_of(root);
                #[expect(clippy::unwrap_used, reason = "a pending root's queue has a head")]
                let slot = q.head.unwrap();
                q.head = (*slot.as_ref().state().next_pending.get()).take();
                if q.head.is_none() {
                    q.tail = None;
                }
                (slot, q.head.is_none())
            };
            if emptied {
                Self::unlink(root);
                if (*inbox.head.get()).is_none() {
                    inbox.clear();
                }
            }
            self.queued -= 1;
            Some(slot)
        }
    }
    /// Each inbox's queued slot ids by root, for routing laws.
    #[cfg(feature = "unit-check")]
    pub(super) fn routed(&self) -> Vec<(u64, Vec<(usize, Vec<usize>)>)> {
        let mut out: Vec<_> = self
            .inboxes()
            .map(|inbox| {
                let mut roots = vec![];
                // SAFETY: the test reads on the owner Unit.
                unsafe {
                    let mut root = *inbox.head.get();
                    while let Some(r) = root {
                        let q = &*Self::queue_of(r);
                        // The routing invariant: a linked list belongs to a
                        // root on its live inbox, and holds only that root's slots.
                        assert_eq!(q.inbox, Some(NonNull::from(inbox)));
                        assert!((*r.as_ref().state().links.get()).parent.is_none());
                        assert_eq!(Self::live_inbox(r), NonNull::from(inbox));
                        let mut slots = vec![];
                        let mut slot = q.head;
                        while let Some(s) = slot {
                            assert_eq!(Payer(s).root().0, r);
                            slots.push(s.as_ref().state().id);
                            slot = *s.as_ref().state().next_pending.get();
                        }
                        assert_eq!(q.tail.map(|t| t.as_ref().state().id), slots.last().copied());
                        slots.sort();
                        roots.push((r.as_ref().state().id, slots));
                        root = q.next;
                    }
                }
                roots.sort();
                (inbox.owner, roots)
            })
            .filter(|(_, roots)| !roots.is_empty())
            .collect();
        let mut unassigned = 0;
        let mut slot = self.unassigned;
        while let Some(s) = slot {
            unassigned += 1;
            // SAFETY: as above.
            slot = unsafe { *s.as_ref().state().next_pending.get() };
        }
        let listed: usize = out
            .iter()
            .flat_map(|(_, roots)| roots.iter().map(|(_, slots)| slots.len()))
            .sum();
        assert_eq!(listed + unassigned, self.queued);
        out.sort();
        out
    }
    #[cfg(feature = "unit-check")]
    pub(super) fn pending_for(&self, owner: u64) -> bool {
        self.get_inbox(owner).is_some_and(Inbox::pending)
    }
}

type ReservedRefund = (Payer, u64, fn(Payer, u64));

impl Domain {
    /// The owner's routing. Single-consumer invariant: only the owner Unit
    /// dereferences this pointer (Law 1 keeps one worker inside it at a time),
    /// or `Funding::drop` under `retire` after `close_mail` has seen `posters`
    /// reach zero. Foreign posters touch only `mail`, `pending` and `posters`.
    /// Each site takes one `&mut` for a scope that ends before any other
    /// site's can begin, so no two references to the cell are live at once.
    #[inline(always)]
    pub(super) fn remote(&self) -> *mut Remote {
        self.expanded().remote.get()
    }
    #[cfg(feature = "unit-check")]
    pub(super) fn remote_for_test(&self) -> &Remote {
        // SAFETY: tests read routing on the owner's thread, between operations.
        unsafe { &*self.remote() }
    }
    /// Fold the final batch at retirement, flushing any held foreign posts.
    pub(super) fn fold_retired(remote: &mut Remote, batch: Batch) {
        Self::fold(
            remote,
            batch,
            None,
            #[cfg(feature = "record")]
            None,
        );
        #[cfg(feature = "record")]
        std::mem::take(&mut remote.replay).finish(|record, bytes| {
            // Held posts pin the original Slot whose ABI prefix is this record.
            remote.enqueue(Payer(record.cast()), bytes, None);
        });
    }

    /// Feed a mailbox batch, newest first, into the owner's unassigned list in
    /// posting order. The owner Unit only.
    pub(super) fn fold(
        remote: &mut Remote,
        batch: Batch,
        mut reserved: Option<&mut Vec<ReservedRefund>>,
        #[cfg(feature = "record")] hold_foreign: Option<usize>,
    ) {
        batch.fold(|post| {
            // An unapplied post retains its slot, whose local ABI record is at offset zero.
            let payer = Payer(post.payer.cast());
            if let Some(finish) = post.finish_reservation
                && let Some(out) = reserved.as_deref_mut()
            {
                out.push((payer, post.bytes, finish));
                return;
            }
            #[cfg(feature = "record")]
            if let Some(own) = hold_foreign
                && post.retirement.is_none()
                && post.from.is_some_and(|from| from != own)
            {
                remote.replay.post(post.payer, post.bytes);
                return;
            }
            remote.enqueue(payer, post.bytes, None);
            #[cfg(feature = "record")]
            if let Some(retirement) = post.retirement {
                remote
                    .retirements
                    .entry(payer.0)
                    .or_default()
                    .push(retirement);
            } else if let Some(from) = post.from {
                // A UDP retirement is its `RETIRED` frame, not a refund take.
                remote.taken.push((payer, post.bytes, from, post.counted));
            }
        });
    }
    /// Whether a bound owner has refunds to fold: its inbox's, or any mail.
    #[inline(always)]
    pub(super) fn bound_pending(&self, inbox: &Inbox) -> bool {
        inbox.pending() || self.mail.pending()
    }
}

impl Payer {
    /// Post a refund from another Unit. The unapplied bytes (or zero pin) keep
    /// the slot and Domain alive until the owner folds the post; `posters`
    /// keeps the Domain alive from the push to this call's last touch.
    #[cold]
    pub(super) fn remote_refund(self, bytes: u64) {
        self.post_refund(
            bytes,
            None,
            #[cfg(feature = "record")]
            None,
            #[cfg(feature = "record")]
            false,
            #[cfg(feature = "record")]
            None,
        );
    }

    /// Post a counted charge's release from another unit: its refund `TAKE`
    /// in the paying unit is a counted one.
    #[cfg(feature = "record")]
    #[cold]
    pub(super) fn remote_refund_counted(self, bytes: u64) {
        self.post_refund(bytes, None, None, true, None);
    }

    /// Post a charge's release whose last external holder dropped while the
    /// owner's `take_over` pinned its cell: mark a foreign poster (`0`, never a
    /// `Cell` address) so the owner's next drain writes its `refund` take after
    /// the helper-end take.
    #[cfg(feature = "record")]
    #[cold]
    pub(super) fn remote_refund_foreign(self, bytes: u64, counted: bool) {
        self.post_refund(bytes, None, None, counted, Some(0));
    }

    #[cold]
    pub(super) fn remote_finish_reserved(self, bytes: u64) {
        self.post_refund(
            bytes,
            Some(Self::finish_reserved_local),
            #[cfg(feature = "record")]
            None,
            #[cfg(feature = "record")]
            false,
            #[cfg(feature = "record")]
            None,
        );
    }

    #[cfg(feature = "record")]
    pub fn is_current_owner(self, local: Payer) -> bool {
        self.same_domain(local)
            && self.forest().record(self.root()).live.owner == crate::tasks::running::current_id()
    }

    #[cfg(feature = "record")]
    pub fn post_retirement(self, bytes: u64, retirement: crate::recording::Retirement) {
        self.post_refund(bytes, None, Some(retirement), false, None);
    }

    fn post_refund(
        self,
        bytes: u64,
        finish_reservation: Option<fn(Payer, u64)>,
        #[cfg(feature = "record")] retirement: Option<crate::recording::Retirement>,
        #[cfg(feature = "record")] counted: bool,
        #[cfg(feature = "record")] foreign: Option<usize>,
    ) {
        let d = self.domain();
        let posted = d.mail.post(
            &d.pending,
            Refund {
                payer: self.0.cast(),
                bytes,
                finish_reservation,
                #[cfg(feature = "record")]
                retirement,
                #[cfg(feature = "record")]
                from: foreign.or_else(|| {
                    crate::tasks::running::current_group().map(|group| group.poster_address())
                }),
                #[cfg(feature = "record")]
                counted,
            },
        );
        if !posted {
            self.retired_refund(bytes);
        }
    }
    /// A refund after the last handle dropped: no owner remains to fold it.
    #[cold]
    fn retired_refund(self, bytes: u64) {
        let d = self.domain();
        let guard = d
            .retire
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let empty = if d.compact() {
            d.refund_root(bytes);
            d.root_settled()
        } else {
            let f = self.forest();
            f.refund(self, bytes);
            f.retired_bytes -= bytes;
            f.retired_bytes == 0 && f.zeros == 0
        };
        let domain = self.slot().domain;
        drop(guard);
        if empty {
            // SAFETY: all handles, zero leases and outstanding bytes are gone.
            unsafe {
                Domain::dispose(domain);
            }
        }
    }
}

impl Funding {
    #[cfg(feature = "record")]
    pub(super) fn apply_replayed_refund(
        &self,
        credit: hirsel_tape_format::Credit,
    ) -> Result<(), &'static str> {
        let hirsel_tape_format::Credit { limit, amount, .. } = credit;
        let domain = self.payer.get().domain();
        let f = self.payer.get().forest();
        let payer = f
            .slots()
            .find_map(|slot| {
                // SAFETY: called on the owning unit with exclusive routing custody.
                let links = unsafe { &*slot.state().links.get() };
                (links.live.inbox != NonNull::dangling() && links.ordinal == limit)
                    .then(|| Payer(NonNull::from(slot)))
            })
            .ok_or("no limit record with that ordinal")?;
        if amount == 0 {
            let pending_zeros = payer.slot().state().pending_zeros.get();
            if pending_zeros >= f.zeros {
                return Err("a zero refund for a limit with no zero pin");
            }
        } else {
            // SAFETY: the owning unit has exclusive custody of local balances.
            let outstanding = unsafe { (*payer.local()).outstanding };
            let pending = payer.slot().state().pending.get();
            if pending
                .checked_add(amount)
                .is_none_or(|sum| sum > outstanding)
            {
                return Err("a refund larger than the limit's outstanding bytes");
            }
        }
        // SAFETY: drains run on the owner Unit.
        let remote = unsafe { &mut *domain.remote() };
        remote.replay.take(payer.0.cast(), amount);
        remote.enqueue(payer, amount, None);
        self.drain_locked(remote, false);
        domain
            .mail
            .publish_pending(&domain.pending, remote.pending());
        remote.reap(domain);
        self.normalize();
        Ok(())
    }
    #[cold]
    pub fn drain_pending(&self) {
        let domain = self.payer.get().domain();
        #[cfg(feature = "record")]
        let recording = crate::tasks::running::current_group().is_some();
        #[cfg(not(feature = "record"))]
        let recording = false;
        if domain.compact()
            && !recording
            && domain.inbox.owner() == crate::tasks::running::current_id()
        {
            // One root with no nested scopes cannot have a reserved-cell post
            // or a forwarded payer. Only this task may apply these credits.
            let batch = unsafe { domain.mail.take() };
            batch.fold(|post| domain.refund_root(post.bytes));
            domain.mail.publish_pending(&domain.pending, false);
            return;
        }
        let mut reserved = Vec::new();
        {
            // SAFETY: drains run on the owner Unit.
            let remote = unsafe { &mut *domain.remote() };
            // SAFETY: drains run on the live domain owner.
            let batch = unsafe { domain.mail.take() };
            #[cfg(feature = "record")]
            let hold_foreign = crate::tasks::running::current_group()
                .filter(|group| group.replaying())
                .map(|group| group.poster_address());
            Domain::fold(
                remote,
                batch,
                Some(&mut reserved),
                #[cfg(feature = "record")]
                hold_foreign,
            );
            self.drain_locked(remote, false);
            // Lower, then recheck the mailbox: a post pushed after the swap either
            // shows here or raises `pending` after this store (both SeqCst).
            domain
                .mail
                .publish_pending(&domain.pending, remote.pending());
            remote.reap(domain);
        }
        for (payer, bytes, finish) in reserved {
            finish(payer, bytes);
        }
    }
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub(super) fn drain_locked(&self, remote: &mut Remote, retired: bool) {
        // A live drain takes each folded post from another unit, by its limit
        // ordinal; the last handle's drop folds after the unit's `END`.
        #[cfg(feature = "record")]
        for (payer, bytes, from, counted) in std::mem::take(&mut remote.taken) {
            if !retired {
                // SAFETY: the unapplied post pins its slot; the owner reads it.
                let ordinal = unsafe { (*payer.links()).ordinal };
                if let Some(group) = crate::tasks::running::current_group() {
                    group.receive_credit(
                        from,
                        hirsel_tape_format::Credit {
                            limit: ordinal,
                            amount: bytes,
                            counted,
                        },
                    );
                }
            }
        }
        remote.route_unassigned();
        let owner = (!retired).then(crate::tasks::running::current_id);
        let f = self.payer.get().forest();
        while let Some(slot) = remote.pop(owner) {
            // SAFETY: the dirty node retains a charge/zero pin until delivery;
            // pop cleared its intrusive link under the same domain mutex.
            let payer = Payer(slot);
            let slot = payer.slot();
            if let Some(handover) = slot.state().handover.take() {
                (handover.settle)(f, remote, payer, handover.unused);
            }
            let bytes = slot.state().pending.replace(0);
            let zeros = slot.state().pending_zeros.replace(0);
            if bytes != 0 {
                f.refund(payer, bytes);
                if retired {
                    f.retired_bytes -= bytes;
                }
            }
            for _ in 0..zeros {
                f.refund(payer, 0);
            }
            #[cfg(feature = "record")]
            if let Some(events) = remote.retirements.remove(&payer.0)
                && !retired
            {
                for event in events {
                    if let Some(owner) = crate::tasks::running::current_group() {
                        owner.record_retirement(event);
                    }
                }
            }
        }
    }
}

impl Payer {
    /// The record's identity, which keys the cells charged to it.
    pub fn address(self) -> usize {
        self.0.as_ptr().addr()
    }
    /// Record that at least one withdrawable virtual cell is charged to this
    /// slot, enabling `withdraw_limit`/`rekey_limit` lookups when it ends or unites.
    pub fn mark_has_cells(self) {
        self.slot().state().has_cells.set(true);
    }
    /// Refund a run-owned charge that is freed before the run ends.
    pub fn refund_run_owned(self, bytes: u64) {
        self.domain().run_owned.fetch_sub(bytes, Ordering::Relaxed);
        self.refund(bytes);
    }
}

impl Funding {
    /// MEM-24: free the provide cells charged to this limit before its unused
    /// bytes are counted; whether the limit is then whole and unshared.
    #[cold]
    pub(super) fn withdraw_cells(&mut self) -> bool {
        let payer = self.payer.get();
        // SAFETY: `withdraw_cells` runs only while exiting a nested scope (expanded domain).
        if !unsafe { payer.slot().state_expanded().has_cells.replace(false) }
            || !crate::cell::withdraw_limit(payer.address())
        {
            return false;
        }
        // SAFETY: the active context pins its canonical record exclusively.
        unsafe {
            (*payer.links()).refs == 1
                && (*payer.local()).available == (*payer.links()).live.capacity
        }
    }

    /// MEM-24: withdraw any provide cells charged to a Unit's root limit when
    /// the Unit ends, applying their refunds to the root record before its
    /// remaining `run_owned()` and `usage()` are read.
    #[cold]
    pub fn withdraw_root_cells(&self) {
        let payer = self.payer.get().canonical();
        let d = payer.domain();
        if d.compact() {
            return;
        }
        // SAFETY: `d` is expanded and the ending Unit owns its root exclusively.
        if !unsafe { payer.slot().state_expanded().has_cells.replace(false) } {
            return;
        }
        if crate::cell::withdraw_limit(payer.address()) {
            // SAFETY: the ending Unit exclusively owns `remote` and `forest`.
            let remote = unsafe { &mut *d.remote() };
            let f = payer.forest();
            remote.route_unassigned();
            while let Some(slot) = remote.pop(None) {
                let target = Payer(slot);
                let slot = target.slot();
                if let Some(handover) = slot.state().handover.take() {
                    (handover.settle)(f, remote, target, handover.unused);
                }
                let bytes = slot.state().pending.replace(0);
                let zeros = slot.state().pending_zeros.replace(0);
                if bytes != 0 {
                    f.refund(target, bytes);
                }
                for _ in 0..zeros {
                    f.refund(target, 0);
                }
            }
            d.mail.publish_pending(&d.pending, remote.pending());
            remote.reap(d);
        }
    }
}
