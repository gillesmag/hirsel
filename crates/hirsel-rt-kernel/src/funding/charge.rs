//! A byte charge held outside a task: refunded when its holder drops it, and
//! taken over by the owner when the Unit whose limit paid it ends first (CONC-15).
use super::Payer;
use std::sync::{Arc, Mutex, Weak};

pub struct Charge(Payer, u64);

impl Drop for Charge {
    fn drop(&mut self) {
        self.0.refund(self.1);
    }
}

/// A charge that the release of its designation, or of the last designation of
/// sealed bytes, refunds. When the unit whose limit paid it ends first, its owner
/// takes the charge over (CONC-15).
pub struct ChargeCell {
    charge: Mutex<Option<Charge>>,
    /// A UDP pool's `RETIRED`, reached under `charge`'s lock: the end take
    /// that adopts the charge makes it the owner's.
    #[cfg(feature = "record")]
    retirement: Mutex<Option<crate::recording::Retirement>>,
    #[cfg(feature = "record")]
    retired: std::sync::atomic::AtomicBool,
    /// A key object's or registry entry's survivor name: its stream and its
    /// number among the charges that unit tracked.
    #[cfg(feature = "record")]
    pub made: Option<hirsel_tape_format::SurvivorName>,
    /// Its charge is released by a run-wide count, or it is a key object's
    /// charge an owner adopted: its release is a counted `refund` take in
    /// the paying unit's stream (recording.md, "Charges released by a
    /// run-wide count").
    #[cfg(feature = "record")]
    counted: std::sync::atomic::AtomicBool,
}

#[cfg(feature = "record")]
impl Drop for ChargeCell {
    fn drop(&mut self) {
        if self.is_counted()
            && let Some(charge) = self
                .charge
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        {
            charge.release_counted();
        }
    }
}

// SAFETY: an outstanding charge pins its payer slot, and a refund settles from
// any unit (MEM-20).
unsafe impl Send for ChargeCell {}
// SAFETY: the charge is reached only under its mutex.
unsafe impl Sync for ChargeCell {}

impl ChargeCell {
    pub fn new(charge: Charge) -> Arc<Self> {
        Arc::new(Self {
            charge: Mutex::new(Some(charge)),
            #[cfg(feature = "record")]
            retirement: Mutex::new(None),
            #[cfg(feature = "record")]
            retired: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "record")]
            made: None,
            #[cfg(feature = "record")]
            counted: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// A tracked charge's cell, named as its helper-end survivor.
    #[cfg(feature = "record")]
    #[expect(clippy::unwrap_used, reason = "the new cell is unshared")]
    pub fn named(charge: Charge, made: Option<hirsel_tape_format::SurvivorName>) -> Arc<Self> {
        let mut cell = Self::new(charge);
        Arc::get_mut(&mut cell).unwrap().made = made;
        cell
    }

    pub fn take_charge(&self, payer: Payer) -> Option<Charge> {
        let mut charge = self
            .charge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if charge.as_ref().is_some_and(|c| c.0.same_domain(payer)) {
            charge.take()
        } else {
            None
        }
    }

    #[cfg(feature = "record")]
    pub fn record_retirement(&self, retirement: crate::recording::Retirement) {
        let _charge = self
            .charge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            self.retirement
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .replace(retirement)
                .is_none()
        );
    }

    #[cfg(feature = "record")]
    pub fn retire(&self) {
        let mut charge = self
            .charge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(retirement) = *self
            .retirement
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        else {
            return;
        };
        self.retired
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let previous = charge.take();
        drop(charge);
        if let Some(previous) = previous {
            previous.retire(retirement);
        }
    }

    /// A counted release (recording.md, "Charges released by a run-wide
    /// count"): refund the charge if `local`'s unit pays it, and give the
    /// credit its `refund` take names at this drop. A charge another unit pays
    /// is left to the cell's drop, which posts it there.
    #[cfg(feature = "record")]
    pub fn release_paid(&self, local: Payer) -> Option<hirsel_tape_format::Credit> {
        let mut charge = self
            .charge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !charge.as_ref().is_some_and(|c| c.0.same_domain(local)) {
            return None;
        }
        let previous = charge.take()?;
        drop(charge);
        let credit = previous.credit(self.is_counted());
        drop(previous);
        Some(credit)
    }

    #[cfg(feature = "record")]
    fn is_counted(&self) -> bool {
        self.counted.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A counted charge's cell (recording.md, "Charges released by a
    /// run-wide count"). A replay releases the charge only at the `refund`
    /// take that names it, never at its last holder's drop: the unit
    /// replaying keeps the cell until then.
    pub fn counted(charge: Charge) -> Arc<Self> {
        Self::count(Self::new(charge))
    }

    /// `named`, for a counted charge.
    #[cfg(feature = "record")]
    pub fn named_counted(
        charge: Charge,
        made: Option<hirsel_tape_format::SurvivorName>,
    ) -> Arc<Self> {
        Self::count(Self::named(charge, made))
    }

    fn count(cell: Arc<Self>) -> Arc<Self> {
        #[cfg(feature = "record")]
        {
            cell.counted
                .store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(group) = crate::tasks::running::current_group().filter(|g| g.replaying()) {
                group.count(cell.clone());
            }
        }
        cell
    }

    /// Replay of a counted release: the charge the `refund` take names, if
    /// this cell holds it.
    #[cfg(feature = "record")]
    pub fn take_credit(&self, credit: &hirsel_tape_format::Credit) -> Option<Charge> {
        let mut charge = self
            .charge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if charge.as_ref().is_some_and(|c| c.credit(true) == *credit) {
            charge.take()
        } else {
            None
        }
    }

    /// The charge the cell still holds.
    pub fn take(&self) -> Option<Charge> {
        self.charge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    #[cfg(feature = "record")]
    pub fn refund_replayed(&self, payer: Payer) -> bool {
        let mut charge = self
            .charge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !charge.as_ref().is_some_and(|c| c.0.is_current_owner(payer)) {
            return false;
        }
        let previous = charge.take();
        drop(charge);
        drop(previous);
        true
    }
}

impl Charge {
    pub fn new(payer: Payer, bytes: u64) -> Self {
        Self(payer, bytes)
    }

    pub fn bytes(&self) -> u64 {
        self.1
    }

    /// Hold `bytes` from now on; the caller has refunded the difference.
    pub fn set_bytes(&mut self, bytes: u64) {
        self.1 = bytes;
    }

    pub fn partition(&mut self, bytes: u64) -> Self {
        self.1 -= bytes;
        Self(self.0, bytes)
    }

    /// Its payer's limit ordinal and its bytes, as a `refund` take names them.
    #[cfg(feature = "record")]
    fn credit(&self, counted: bool) -> hirsel_tape_format::Credit {
        hirsel_tape_format::Credit {
            // SAFETY: the outstanding charge pins its payer slot.
            limit: unsafe { (*self.0.links()).ordinal },
            amount: self.1,
            counted,
        }
    }

    /// A counted charge's release where no site released it first: in the
    /// recording paying unit's running task, its counted `refund` take at
    /// the take point the release reached (a key object's drop); elsewhere a
    /// settle whose post from another unit is counted. A replay releases a
    /// counted charge at the take that names it, so its drop only refunds.
    #[cfg(feature = "record")]
    fn release_counted(self) {
        let context = crate::tasks::current_context();
        let charge = std::mem::ManuallyDrop::new(self);
        match crate::tasks::running::current_group() {
            Some(group) if group.replaying() => drop(std::mem::ManuallyDrop::into_inner(charge)),
            // SAFETY: the running task pins its context and its limit.
            Some(group)
                if !context.is_null()
                    && charge.0.same_domain(unsafe { (*context).current.payer() }) =>
            {
                let charge = std::mem::ManuallyDrop::into_inner(charge);
                let credit = charge.credit(true);
                drop(charge);
                group.take_refund(credit);
            }
            _ if charge.1 != 0 => charge.0.settle_counted(charge.1),
            _ => {}
        }
    }

    #[cfg(feature = "record")]
    fn post_foreign(self, counted: bool) {
        let charge = std::mem::ManuallyDrop::new(self);
        if charge.1 != 0 {
            charge.0.remote_refund_foreign(charge.1, counted);
        }
    }

    #[cfg(feature = "record")]
    fn retire(self, retirement: crate::recording::Retirement) {
        let charge = std::mem::ManuallyDrop::new(self);
        charge.0.post_retirement(charge.1, retirement);
    }
}

/// A designation still held when the unit that paid for it ended, and its bytes.
pub type HandedOver = Vec<HandedCharge>;

pub struct HandedCharge {
    weak: Weak<ChargeCell>,
    bytes: u64,
    /// Its survivor name, if the recording gave it one.
    #[cfg(feature = "record")]
    pub name: Option<hirsel_tape_format::SurvivorName>,
    // A pool can physically retire between the hand-over and the end take.
    // Keep its pending tape identity until the new payer can receive the input.
    #[cfg(feature = "record")]
    retiring: Option<Arc<ChargeCell>>,
}

impl HandedCharge {
    /// A pool's or tracked charge's hand-over, named as its cell names it:
    /// by its `RETIRED` if it has one, else as the charge it was made.
    pub fn new(cell: &Arc<ChargeCell>, bytes: u64) -> Self {
        #[cfg(feature = "record")]
        let retirement = *cell
            .retirement
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(feature = "record")]
        let name = retirement.map(|r| r.survivor()).or(cell.made);
        Self {
            weak: Arc::downgrade(cell),
            bytes,
            #[cfg(feature = "record")]
            name,
            #[cfg(feature = "record")]
            retiring: retirement.is_some().then(|| cell.clone()),
        }
    }

    /// A designation's or sealed bytes' hand-over, which no pool retires.
    #[cfg(feature = "record")]
    pub fn named(
        cell: &Arc<ChargeCell>,
        bytes: u64,
        name: hirsel_tape_format::SurvivorName,
    ) -> Self {
        Self {
            weak: Arc::downgrade(cell),
            bytes,
            name: Some(name),
            retiring: None,
        }
    }
}

impl HandedCharge {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

/// What [`take_over`] adopted: the indices of the handed-over charges the
/// owner took, and the temporary strong pins on their cells kept until the
/// helper-end `TAKE` is written.
pub struct TakenOver {
    pub indices: Vec<usize>,
    #[cfg(feature = "record")]
    cells: Vec<Arc<ChargeCell>>,
}

#[cfg(feature = "record")]
impl Drop for TakenOver {
    fn drop(&mut self) {
        // Drop the temporary pins after `takes::end_take` wrote the helper-end
        // `TAKE`. If another unit dropped the last real holder while
        // `take_over` held its pin, post its refund to the owner's mailbox so
        // the next drain records it after the helper-end `TAKE`, whether
        // `end_take` ran in a task or a pump.
        for cell in self.cells.drain(..) {
            if let Ok(mut cell) = Arc::try_unwrap(cell)
                && let Some(charge) = cell
                    .charge
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            {
                charge.post_foreign(cell.is_counted());
            }
        }
    }
}

/// The owner's end take moves each still-held charge to its part of the
/// helper's reservation, and gives back the indices of the charges it took:
/// the survivors its `TAKE` lists. A pool's `RETIRED` becomes the owner's.
pub fn take_over(handed: &HandedOver, mut payer: impl FnMut(u64) -> Payer) -> TakenOver {
    let mut indices = Vec::new();
    #[cfg(feature = "record")]
    let mut cells = Vec::new();
    for (index, handed) in handed.iter().enumerate() {
        if let Some(cell) = handed.weak.upgrade() {
            let mut charge = cell
                .charge
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if charge.is_none() {
                indices.push(index);
                let adopted = Charge(payer(handed.bytes), handed.bytes);
                // A key object's adopted charge is counted from now on: its
                // release is a counted `refund` take of the adopting unit.
                #[cfg(feature = "record")]
                if handed
                    .name
                    .is_some_and(|n| n.kind == hirsel_tape_format::SurvivorKind::KeyObject)
                {
                    cell.counted
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                #[cfg(feature = "record")]
                if handed.retiring.is_some() {
                    let mut retirement = cell
                        .retirement
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    #[expect(clippy::unwrap_used, reason = "a retiring handoff has one")]
                    let retirement = retirement.as_mut().unwrap();
                    if let Some(owner) = crate::tasks::running::current_group() {
                        retirement.owner = owner.recording();
                    }
                    if cell.retired.load(std::sync::atomic::Ordering::Relaxed) {
                        let retirement = *retirement;
                        drop(charge);
                        adopted.retire(retirement);
                        continue;
                    }
                }
                *charge = Some(adopted);
                drop(charge);
                #[cfg(feature = "record")]
                cells.push(cell);
            }
        }
    }
    TakenOver {
        indices,
        #[cfg(feature = "record")]
        cells,
    }
}
