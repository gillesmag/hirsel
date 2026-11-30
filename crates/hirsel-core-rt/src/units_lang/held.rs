use super::{LangUnit, Map, map};
pub(super) use hirsel_rt_kernel::unit::ledger::charge::Held;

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
        if let Some(charges) = self
            .operations
            .as_mut()
            .and_then(|ops| ops.charges.as_mut())
        {
            charges.retained.remove(&id);
        }
    }

    pub(super) fn charges(&mut self) -> &mut UnitCharges {
        self.operations().charges.get_or_insert_with(Box::default)
    }

    pub(crate) fn home_node(&mut self, node: usize, bytes: u64) {
        self.charges().homed.insert(node, bytes);
    }

    pub(crate) fn release_node(&mut self, node: usize) {
        if let Some(charges) = self
            .operations
            .as_mut()
            .and_then(|ops| ops.charges.as_mut())
        {
            charges.homed.remove(&node);
            charges.retained.remove(&node);
        }
    }
}
