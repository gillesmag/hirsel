//! L1 (MEM-19): `widen` and `give_back`, the two ways a live limit changes.
//! Both move room, never outstanding charges, inside one Unit's table, and
//! credit another task's record the way a MEM-20 refund does: at once for the
//! running owner, otherwise recorded now and applied at the owner's next event.
use super::*;

impl Payer {
    /// The live capacity of this canonical record.
    fn live_capacity(self) -> u64 {
        if self.domain().compact() {
            return self.domain().initial_capacity();
        }
        // SAFETY: the running owner Unit holds routing custody.
        unsafe { (*self.links()).live.capacity }
    }

    /// Move this canonical record's capacity and room together.
    fn resize(self, grow: bool, bytes: u64) {
        // SAFETY: the running owner Unit holds routing custody, and the caller
        // checked the room (give_back) or admitted the bytes (widen).
        unsafe {
            let local = &mut *self.local();
            if self.domain().compact() {
                let capacity = self.domain().initial_capacity();
                let capacity = if grow {
                    capacity + bytes
                } else {
                    capacity - bytes
                };
                self.slot().detail.set(SlotDetail { capacity });
            } else {
                let live = &mut (*self.links()).live;
                live.capacity = if grow {
                    live.capacity + bytes
                } else {
                    live.capacity - bytes
                };
            }
            local.available = if grow {
                local.available + bytes
            } else {
                local.available - bytes
            };
        }
    }

    /// The parent this canonical record was reserved from, led by its current record.
    fn funder(self) -> Option<Payer> {
        if self.domain().compact() {
            return None;
        }
        // SAFETY: the running owner Unit holds routing custody.
        unsafe { (*self.links()).live.parent }.map(Payer::canonical)
    }

    fn owner(self) -> u64 {
        if self.domain().compact() {
            return self.domain().inbox.owner();
        }
        // SAFETY: the running owner Unit holds routing custody.
        unsafe { (*self.links()).live.owner }
    }

    /// Credit `bytes` of room to this canonical record, growing its capacity
    /// too when `grow`. Its running owner sees the room at once; another task
    /// sees it at its next event, as a refund (MEM-20), while the capacity is
    /// already the record's. The bytes ride as an outstanding charge until then.
    fn credit(self, bytes: u64, grow: bool) {
        if bytes == 0 {
            return;
        }
        let owner = self.owner();
        if owner == crate::tasks::running::current_id() {
            if grow {
                self.resize(true, bytes);
            } else {
                // SAFETY: the running owner exclusively owns its local record.
                unsafe { (*self.local()).available += bytes };
            }
            return;
        }
        // Another task's record is never a compact root: its nested record
        // expanded the table.
        let d = self.domain();
        // SAFETY: the running owner Unit holds routing custody; the other task
        // is suspended and the outstanding bytes pin the slot until its drain.
        unsafe {
            if grow {
                (*self.links()).live.capacity += bytes;
            }
            (*self.local()).outstanding += bytes;
        }
        d.operations.record_refund(owner, bytes);
        // SAFETY: Funding methods run on the owner Unit.
        unsafe { &mut *d.remote() }.enqueue(self, bytes, Some(self));
        d.operations.poll_after_refund();
    }
}

impl Funding {
    /// The running task's own limit: the outermost live record it owns, which
    /// spawn reserved for it (or the Unit's root for its first task).
    fn task_root(&self) -> Payer {
        let mut record = self.payer.get().canonical();
        let owner = record.owner();
        while let Some(parent) = record.funder() {
            if parent.owner() != owner {
                break;
            }
            record = parent;
        }
        record
    }

    /// The Unit's root limit, which no record in the Unit funded.
    fn unit_root(&self) -> Payer {
        let mut record = self.payer.get().canonical();
        while let Some(parent) = record.funder() {
            record = parent;
        }
        record
    }

    /// Whether this current limit is `funder` or was reserved, at any depth, from it.
    fn within(&self, funder: Payer) -> bool {
        let mut record = Some(self.payer.get().canonical());
        while let Some(r) = record {
            if r == funder {
                return true;
            }
            record = r.funder();
        }
        false
    }

    fn refuse(&self, requested: u64, available: u64) -> Capacity {
        self.payer
            .get()
            .domain()
            .operations
            .refused(requested, available)
    }

    /// `task.widen`: admit `bytes` against this, the holder's current limit,
    /// and grow `child`'s own limit by them. The child's funder receives them
    /// back with the unused part at its end (MEM-20), so the holder's current
    /// limit must lie within that funder and outside the child's own limit,
    /// whose bytes would only move inside it: otherwise, and for a child in
    /// another table, the refusal reports nothing available.
    /// # Safety
    /// `child` is a live task's current funding in this Unit, which the caller
    /// keeps pinned and suspended; the caller is inside its commit.
    pub unsafe fn widen(&self, child: &Funding, bytes: u64) -> Result<(), Capacity> {
        let holder = self.payer.get();
        if !holder.same_domain(child.payer.get()) {
            return Err(self.refuse(bytes, 0));
        }
        let target = child.task_root();
        if !target.funder().is_some_and(|funder| self.within(funder)) || self.within(target) {
            return Err(self.refuse(bytes, 0));
        }
        self.debit_scope(bytes)?;
        target.credit(bytes, true);
        Ok(())
    }

    /// `task.give_back`: lower the running task's own limit by `bytes` of its
    /// room and credit them to the limit that funded it. A Unit's root has no
    /// funder in the Unit; it is only lowered.
    pub fn give_back(&self, bytes: u64) -> Result<(), Capacity> {
        self.give_back_from(self.task_root(), bytes)
    }

    fn give_back_from(&self, own: Payer, bytes: u64) -> Result<(), Capacity> {
        // SAFETY: the running task owns its own records.
        let available = unsafe { (*own.local()).available };
        if available < bytes {
            return Err(self.refuse(bytes, available));
        }
        own.resize(false, bytes);
        if let Some(funder) = own.funder() {
            funder.credit(bytes, false);
        }
        Ok(())
    }

    /// A host that funds the Unit's root limit from outside it (a pack host
    /// for its Place) grows it by `bytes`, refused past `ceiling`.
    pub fn widen_unit_root(&self, bytes: u64, ceiling: u64) -> Result<(), Capacity> {
        let root = self.unit_root();
        let capacity = root.live_capacity();
        let room = ceiling.saturating_sub(capacity);
        if bytes > room {
            return Err(self.refuse(bytes, room));
        }
        root.credit(bytes, true);
        Ok(())
    }

    /// The host takes `bytes` of the Unit root's room back to its own pool.
    pub fn give_back_unit_root(&self, bytes: u64) -> Result<(), Capacity> {
        self.give_back_from(self.unit_root(), bytes)
    }
}
