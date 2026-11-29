use crate::limit::Funding;

/// During replay a foreign post waits for its recorded position on this owner.
#[cfg(feature = "record")]
pub(crate) fn replaying_refund_owner() -> Option<usize> {
    crate::tasks::current_group()
        .filter(|group| group.replaying())
        .and_then(|_| crate::tape::units::poster())
}

#[cfg(feature = "record")]
pub(crate) fn receive_credit(from: usize, ordinal: u64, bytes: u64) {
    crate::tape::units::refund(from, ordinal, bytes);
}

impl Funding {
    /// Apply only the running owner's ordered refunds. No admission.
    #[inline(always)]
    pub fn drain(&self) {
        if self.pending() {
            self.drain_notified();
        } else {
            #[cfg(feature = "record")]
            self.replay_drains();
        }
    }
    /// The drain of a task's bind before it resumes: a scheduler pump.
    pub(crate) fn drain_at_bind(&self) {
        #[cfg(feature = "record")]
        crate::tape::units::at_bind(|| self.drain());
        #[cfg(not(feature = "record"))]
        self.drain();
    }
    /// A mailbox drain inside an operation: a take-point position.
    pub(crate) fn drain_in_operation(&self) {
        #[cfg(feature = "record")]
        crate::tape::units::reach(crate::tasks::current_group());
        self.drain();
    }
    /// Owner-event delivery only. Routing and folding share the domain mutex.
    /// A union may move the current representative.
    #[cold]
    pub(crate) fn drain_notified(&self) {
        self.drain_pending();
        #[cfg(feature = "record")]
        self.replay_drains();
        self.normalize();
    }
    #[cfg(feature = "record")]
    fn replay_drains(&self) {
        self.replay_refunds();
        self.replay_retirements();
    }
    #[cfg(feature = "record")]
    fn replay_refunds(&self) {
        let Some(group) = crate::tasks::current_group().filter(|g| g.replaying()) else {
            return;
        };
        while let Some((limit, amount, frame)) = crate::tape::units::replay::refund_due(group) {
            if let Err(why) =
                self.apply_replayed_refund(hirsel_tape_format::Credit { limit, amount })
            {
                crate::tape::units::replay::refund_mismatch(group, &frame, why);
                return;
            }
        }
    }
    #[cfg(feature = "record")]
    fn replay_retirements(&self) {
        if let Some(group) = crate::tasks::current_group() {
            group.replay_retirements(self.payer.get());
        }
    }
}
