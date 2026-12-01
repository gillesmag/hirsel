//! An isolate's cause cell is a frame-like charge on the context's limit until a
//! caught failure keeps it; only then does it become a record of its own.
use super::{Capacity, Cell, Funding, Payer};
pub const ISOLATE_CELL: u64 = 32;

impl Payer {
    /// Hand a reservation's record over to the scope it leads to, returning the
    /// cell's charge with it. The record is its own root until this handover
    /// and its cell is its only charge, so the charge goes back to the record's
    /// balance and the merge hands it to the live limit together with the unused
    /// bytes (MEM-20), whichever task drops the cell: never to the inbox of the
    /// task that reserved it, which may have ended.
    #[inline(never)]
    fn finish_reserved(self, charge: u64) {
        let d = self.domain();
        let local = super::BOUND
            .get()
            .is_some_and(|binding| binding.domain == self.slot().domain)
            || d.owner == crate::unit::funding_owner();
        if local && d.handles.get() != 0 {
            self.finish_reserved_local(charge);
        } else {
            self.remote_finish_reserved(charge);
        }
    }

    pub(super) fn finish_reserved_local(self, charge: u64) {
        // SAFETY: the cell owns this unmerged record; no other handle charges it.
        unsafe {
            let r = &mut *self.local();
            debug_assert!((*self.links()).parent.is_none() && r.outstanding == charge);
            r.available += charge;
            r.outstanding = 0;
        }
        let funding = Funding {
            payer: Cell::new(self),
        };
        // The hand-over merges the record or leaves a prepaid queue pin for
        // the recipient. The reservation cell releases its own pin in either case.
        // SAFETY: this cell owns the private reservation through the handover.
        unsafe { funding.end() };
        funding.payer.get().forest().release(self);
        std::mem::forget(funding);
    }
}

impl Funding {
    /// Reserve an isolate cell: debit it from the context's current limit, as a
    /// frame admission is, without replacing the scope or making a record. The
    /// isolate is LIFO within the activation that holds this scope, so the
    /// charge goes back with `isolate_refund` or becomes a record with
    /// `isolate_keep` while the same logical scope is current.
    #[inline(always)]
    pub fn isolate_reserve(&mut self) -> Result<(), Capacity> {
        self.debit_scope(ISOLATE_CELL)
    }

    /// Return an unused isolate cell to the current limit. The context's
    /// record is canonical here: a merge that let a nested scope's record lead
    /// moved this scope's balance into it, so the cell comes back to the same
    /// logical limit it left.
    #[inline(always)]
    pub fn isolate_refund(&self) {
        // SAFETY: the task exclusively owns its live canonical context record.
        unsafe {
            let r = &mut *self.raw_local();
            #[cfg(feature = "prof")]
            self.payer.get().observe(r.available);
            r.available = r.available.wrapping_add(ISOLATE_CELL);
        }
    }

    /// Give a caught failure's reserved cell a record of its own: a child of
    /// the current limit holding the cell's charge, which may outlive the scope
    /// (a replacement cell lives until the task's Context drops). The record
    /// pins its parent and finishes through `Payer::finish_reserved`, which
    /// merges it back into the live limit whichever task drops the cell.
    pub fn isolate_keep(&mut self) -> (Payer, fn(Payer, u64)) {
        let parent = self.payer.get();
        // SAFETY: the task owns the canonical record and its domain's forest.
        unsafe {
            let source = (*parent.links()).live;
            let live = super::Live {
                owner: source.owner,
                inbox: source.inbox,
                capacity: ISOLATE_CELL,
                parent: Some(parent),
            };
            let domain = parent.0.as_ref().domain;
            let forest = &mut *domain.as_ref().expanded().forest.get();
            forest.retain(parent);
            let payer = forest.take(domain, live);
            let record = &mut *payer.local();
            record.available = 0;
            record.outstanding = ISOLATE_CELL;
            (payer, Payer::finish_reserved)
        }
    }
}
