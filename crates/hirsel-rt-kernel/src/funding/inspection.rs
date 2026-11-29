use super::*;
impl Funding {
    pub fn snapshot(&self, depth: usize) -> Vec<String> {
        let payer = self.payer.get();
        let d = payer.domain();
        let f = payer.forest();
        let slot_id = |p: Option<NonNull<Slot>>| p.map(|p| unsafe { p.as_ref().state().id });
        let mut rows = vec![format!(
            "current={} depth={} handles={} length={} free={:?} retired={} zeros={} pending={} attempts={} fail={:?}",
            payer.slot().state().id,
            depth,
            d.handles.get(),
            1 + f.slots.len(),
            slot_id(f.free),
            f.retired_bytes,
            f.zeros,
            d.pending.load(Ordering::Acquire),
            f.attempts,
            f.fail
        )];
        for (id, s) in f.slots().enumerate() {
            let r = f.record(Payer(NonNull::from(s)));
            let balance = unsafe { &*s.local.get() };
            rows.push(format!(
            "{id}: available={} outstanding={} refs={} parent={:?} rank={} owner={} capacity={} lexical={:?} inbox={:?} free={:?} occupied={} pending={} zeros={} next={:?}",
            balance.available, balance.outstanding, r.refs, r.parent.map(|p| p.slot().state().id), r.rank, r.live.owner, r.live.capacity,
            r.live.parent.map(|p| p.slot().state().id),
            r.occupied.then(|| unsafe { r.live.inbox.as_ref().debug_state() }),
            slot_id(r.next_free), r.occupied, s.state().pending.load(Ordering::Relaxed),
            s.state().pending_zeros.load(Ordering::Relaxed), slot_id(unsafe { *s.state().next_pending.get() })
        ));
        }
        rows.push(format!(
            "active={:?} reap={:?} remote={:?}",
            BOUND
                .get()
                .filter(|binding| std::ptr::eq(binding.domain.as_ptr(), d))
                .map(|binding| unsafe { binding.inbox.as_ref().debug_state() }),
            d.expanded()
                .reap_inboxes
                .get()
                .map(|p| unsafe { p.as_ref().debug_state() }),
            d.remote_for_test().debug_state()
        ));
        rows
    }

    pub fn exit_for_comparison(&mut self) {
        let balance = unsafe { &*self.raw_local() };
        let r = unsafe { &*self.payer.get().links() };
        if r.refs == 1 && balance.available == r.live.capacity {
            self.exit();
        } else {
            self.exit_general();
        }
    }
    pub fn zero_pins(&self) -> usize {
        self.payer.get().forest().zeros
    }
    pub fn slot_id(&self) -> usize {
        self.payer.get().slot().state().id
    }
    pub fn inbox_count(&self) -> usize {
        self.payer.get().domain().remote_for_test().inbox_count()
    }
    pub fn remote_pending(&self) -> bool {
        self.payer.get().domain().remote_for_test().pending()
    }
    pub fn pending_for(&self, owner: u64) -> bool {
        self.payer
            .get()
            .domain()
            .remote_for_test()
            .pending_for(owner)
    }
    pub fn routed(&self) -> Vec<(u64, Vec<(usize, Vec<usize>)>)> {
        self.payer.get().domain().remote_for_test().routed()
    }
}
impl Payer {
    pub fn outstanding_by_slot(self) -> Vec<(bool, u64)> {
        self.forest()
            .slots()
            .map(|slot| {
                let payer = Payer(NonNull::from(slot));
                (payer == self, unsafe { (*payer.local()).outstanding })
            })
            .collect()
    }
}
