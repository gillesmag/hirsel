use super::{LangUnit, Map, map};
use hirsel_rt_kernel::{Context, funding::Payer, limit::Capacity};

/// Bytes admitted from `payer` and held for the unit runtime; the limit
/// record stays live while they are outstanding. Dropping a part refunds it
/// at the unit.
pub(super) struct Held {
    pub(super) payer: Payer,
    pub(super) bytes: u64,
}

impl Held {
    pub(super) fn admit(context: &Context, bytes: u64) -> Result<Self, Capacity> {
        let payer = unsafe { context.current.payer() };
        payer.admit(Some(bytes))?;
        Ok(Held { payer, bytes })
    }

    /// A part of at most `bytes`, refunded on its own.
    pub(super) fn split(&mut self, bytes: u64) -> Held {
        let bytes = bytes.min(self.bytes);
        self.bytes -= bytes;
        Held {
            payer: self.payer,
            bytes,
        }
    }

    /// Hand `bytes` to an owner that refunds them itself.
    pub(super) fn partition(&mut self, bytes: u64) -> Payer {
        self.bytes -= bytes;
        self.payer
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.bytes != 0 {
            self.payer.settle_at_unit(self.bytes);
        }
    }
}

/// Charges retained by a Unit for resources that can outlive their creator.
pub(super) struct UnitCharges {
    /// Header and unused room of cleaned connections, until the last release;
    /// likewise the bytes of an ended helper's live `Shared` nodes.
    pub(super) retained: Map<usize, Held>,
    /// Each live `Shared` node made here, with the bytes it holds (CONC-15).
    pub(super) homed: Map<usize, u64>,
    /// Run-owned grants paid from helper reservations, held until this unit ends.
    pub(super) run_grants: Vec<Held>,
}

impl Default for UnitCharges {
    fn default() -> Self {
        Self {
            retained: map(),
            homed: map(),
            run_grants: Vec::new(),
        }
    }
}

impl LangUnit {
    pub(crate) fn refund_retained(&mut self, id: usize) {
        if let Some(charges) = &mut self.charges {
            charges.retained.remove(&id);
        }
    }

    pub(super) fn charges(&mut self) -> &mut UnitCharges {
        self.charges.get_or_insert_with(Box::default)
    }

    pub(crate) fn home_node(&mut self, node: usize, bytes: u64) {
        self.charges().homed.insert(node, bytes);
    }

    pub(crate) fn release_node(&mut self, node: usize) {
        if let Some(charges) = &mut self.charges {
            charges.homed.remove(&node);
            charges.retained.remove(&node);
        }
    }
}
