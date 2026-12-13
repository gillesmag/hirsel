pub(in crate::launcher) struct PackSlots {
    pub(super) limit: u64,
    held: u64,
}

impl PackSlots {
    pub(in crate::launcher) fn new(limit: u64) -> Self {
        Self { limit, held: 0 }
    }

    pub(super) fn try_take(&mut self) -> bool {
        if self.held >= self.limit {
            return false;
        }
        self.held += 1;
        true
    }

    pub(super) fn give_back(&mut self) {
        self.held -= 1;
    }
}
