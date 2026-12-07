//! Per-execution state read by running tasks and by the fault handler.
use crate::code::custody::GuestOwners;
use crate::run_stop::RunEnd;
pub struct PinTable {
    slots: Vec<Option<crate::code::CodePin>>,
    free: Vec<u32>,
}

impl PinTable {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }
}

/// Allocation ownership supplied only by an execution that can abandon a worker.
struct AllocationCustody {
    raw: fn() -> std::sync::Arc<dyn crate::custody::Ledger>,
    frames: crate::frame_list::MakeCharges,
}

#[repr(C)]
pub struct Generation {
    pub end: RunEnd,
    /// The first hardware fault in loaded code (PACK-9).
    pub code_fault: crate::code::Record,
    pub pool: std::sync::OnceLock<u64>,
    custody: Option<AllocationCustody>,
    pins: std::sync::OnceLock<Box<std::sync::Mutex<PinTable>>>,
    pub raw_storage: std::sync::OnceLock<std::sync::Arc<dyn crate::custody::Ledger>>,
    pub(crate) guest_owners: GuestOwners,
}

const _: () = assert!(std::mem::offset_of!(Generation, end) == 0);

impl Generation {
    pub const fn new(frames: Option<crate::frame_list::MakeCharges>) -> Self {
        Self {
            end: RunEnd::new(),
            code_fault: crate::code::Record::new(),
            pool: std::sync::OnceLock::new(),
            custody: match frames {
                Some(frames) => Some(AllocationCustody {
                    raw: || crate::custody::new_ledger(crate::task_heap::returns::purge),
                    frames,
                }),
                None => None,
            },
            pins: std::sync::OnceLock::new(),
            raw_storage: std::sync::OnceLock::new(),
            guest_owners: GuestOwners::new(),
        }
    }

    pub fn pool(&self) -> u64 {
        *self.pool.get_or_init(crate::code::fresh_pool_id)
    }
    pub fn is_contained(&self) -> bool {
        self.custody.is_some()
    }

    pub(crate) fn current() -> Option<&'static Self> {
        let slot = crate::worker_fault::current_slot()?;
        // SAFETY: the generation binding pins the descriptor through every task use.
        unsafe { slot.generation().cast::<Self>().as_ref() }
    }
    pub fn park(&mut self) {
        if let Some(storage) = self.raw_storage.get_mut()
            && storage.park()
            && std::sync::Arc::get_mut(storage).is_some()
        {
            self.raw_storage.take();
        }
        self.guest_owners.park();
        if let Some(pins) = self.pins.get() {
            // A Held can retain its table address until its destructor returns.
            let mut table = pins.lock().unwrap_or_else(|e| e.into_inner());
            if table.free.len() == table.slots.len() {
                *table = PinTable::new();
            }
        }
    }

    pub fn register_pin(
        &self,
        pin: crate::code::CodePin,
    ) -> (*const std::sync::Mutex<PinTable>, u32) {
        let pins = self
            .pins
            .get_or_init(|| Box::new(std::sync::Mutex::new(PinTable::new())));
        let mut table = pins.lock().unwrap_or_else(|e| e.into_inner());
        let slot = if let Some(slot) = table.free.pop() {
            table.slots[slot as usize] = Some(pin);
            slot
        } else {
            #[expect(clippy::expect_used, reason = "a pin table stays under 2^32 slots")]
            let slot = u32::try_from(table.slots.len()).expect("pin table overflow");
            table.slots.push(Some(pin));
            slot
        };
        (&**pins, slot)
    }

    pub(crate) fn unregister_pin(pins: &std::sync::Mutex<PinTable>, slot: u32) {
        let pin = {
            let mut table = pins.lock().unwrap_or_else(|e| e.into_inner());
            let idx = slot as usize;
            if idx >= table.slots.len() {
                None
            } else {
                let pin = table.slots[idx].take();
                if pin.is_some() {
                    table.free.push(slot);
                }
                pin
            }
        };
        drop(pin);
    }

    pub fn raw_storage(&self) -> Option<&std::sync::Arc<dyn crate::custody::Ledger>> {
        Some(self.raw_storage.get_or_init(self.custody.as_ref()?.raw))
    }

    pub fn frame_charges(&self) -> Option<crate::frame_list::MakeCharges> {
        Some(self.custody.as_ref()?.frames)
    }
}
impl Drop for Generation {
    fn drop(&mut self) {
        if self.end.is_ended() {
            if let Some(storage) = self.raw_storage.get() {
                // SAFETY: the execution owner joined its workers before teardown.
                unsafe { storage.reclaim() };
            }
            self.guest_owners.release_stopped();
        }
    }
}
