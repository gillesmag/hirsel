use super::Funding;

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
    pub fn drain_at_bind(&self) {
        #[cfg(feature = "record")]
        crate::recording::group::at_bind(|| self.drain());
        #[cfg(not(feature = "record"))]
        self.drain();
    }
    /// A mailbox drain inside an operation: a take-point position.
    pub fn drain_in_operation(&self) {
        #[cfg(feature = "record")]
        crate::recording::group::Group::reach(crate::tasks::running::current_group());
        self.drain();
    }
    /// Owner-event delivery only. Routing and folding share the domain mutex.
    /// A union may move the current representative.
    #[cold]
    pub fn drain_notified(&self) {
        self.drain_pending();
        #[cfg(feature = "record")]
        self.replay_drains();
        self.normalize();
    }
    #[cfg(feature = "record")]
    fn replay_drains(&self) {
        // Only a replay whose next frame may be due has a refund or a
        // retirement to take here.
        if crate::tasks::running::current_group().is_some_and(|group| group.due()) {
            self.replay_refunds();
            self.replay_retirements();
        }
    }
    #[cfg(feature = "record")]
    fn replay_refunds(&self) {
        if let Some(group) = crate::tasks::running::current_group() {
            group.replay_credits(&mut |credit| self.apply_replayed_refund(credit));
        }
    }
    #[cfg(feature = "record")]
    fn replay_retirements(&self) {
        if let Some(group) = crate::tasks::running::current_group() {
            // SAFETY: this running handle pins its current record through delivery.
            unsafe { group.replay_retirements(std::ptr::NonNull::new_unchecked(self.raw_local())) };
        }
    }
}
