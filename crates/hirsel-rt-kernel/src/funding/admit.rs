//! Admission against a payer record: block charges, which the block's payer
//! word keeps on this record's `outstanding` until its refund, and frame
//! charges, which no block names and so move only the room.
use super::{Capacity, Funding, LimitRecord, Ordering, Payer};

impl Funding {
    /// Debit `bytes` of room from the context's current limit.
    #[inline(always)]
    pub(super) fn debit_scope(&self, bytes: u64) -> Result<(), Capacity> {
        let parent = self.payer.get();
        // SAFETY: the task exclusively owns this live canonical context record.
        let record = unsafe { &mut *self.raw_local() };
        #[cfg(any(
            feature = "unit-check",
            feature = "testing",
            feature = "charge-observation"
        ))]
        let injected = parent.injected(super::AdmissionSite::Scope, Some(bytes), record.available);
        #[cfg(not(any(
            feature = "unit-check",
            feature = "testing",
            feature = "charge-observation"
        )))]
        let injected = false;
        record
            .debit::<false>(Some(bytes), injected)
            .map_err(|cap| {
                parent
                    .domain()
                    .operations
                    .refused(cap.requested, cap.available)
            })?;
        #[cfg(feature = "prof")]
        parent.observe(record.available);
        #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
        parent.domain().operations.sample();
        Ok(())
    }
}

impl Payer {
    #[inline(always)]
    pub fn admit(self, bytes: Option<u64>) -> Result<(), Capacity> {
        self.debit::<true>(bytes)
    }
    /// Admit a frame charge (`alloc .. frame`). No block holds a payer word
    /// for frame bytes, so the charge pins no slot and stays out of this
    /// record's `outstanding`: a union while the frame lives (an isolate's
    /// cell merging into a bound scope that then outranks this record) may
    /// make another record current, and `refund_frame` credits that one.
    #[inline(always)]
    pub fn admit_frame(self, bytes: Option<u64>) -> Result<(), Capacity> {
        self.debit::<false>(bytes)
    }
    /// Return a frame charge to this record, the context's current one. The
    /// body that admitted it enters no bound scope (frame lists and logs), so
    /// the current limit is the admitting limit, now led by this record.
    #[inline(always)]
    pub fn refund_frame(self, bytes: u64) {
        // SAFETY: the current record is canonical and task-exclusive.
        let r = unsafe { &mut *self.local() };
        #[cfg(feature = "prof")]
        self.observe(r.available);
        r.available = r.available.wrapping_add(bytes);
    }
    #[inline(always)]
    fn debit<const PINS: bool>(self, bytes: Option<u64>) -> Result<(), Capacity> {
        let payer = self;
        // SAFETY: admission takes a canonical live payer under the
        // task's exclusive custody. Block words canonicalize before admission.
        let r = unsafe { &mut *payer.0.as_ptr().cast::<LimitRecord>() };
        #[cfg(any(
            feature = "unit-check",
            feature = "testing",
            feature = "charge-observation"
        ))]
        let injected = {
            let site = if PINS {
                super::AdmissionSite::Block
            } else {
                super::AdmissionSite::Frame
            };
            payer.injected(site, bytes, r.available)
        };
        #[cfg(not(any(
            feature = "unit-check",
            feature = "testing",
            feature = "charge-observation"
        )))]
        let injected = false;
        r.debit::<PINS>(bytes, injected).map_err(|cap| {
            payer
                .domain()
                .operations
                .refused(cap.requested, cap.available)
        })?;
        #[cfg(feature = "prof")]
        payer.observe(r.available);
        #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
        payer.domain().operations.sample();
        Ok(())
    }
    #[expect(clippy::unwrap_used, reason = "admission refuses an unpriced charge")]
    pub fn admit_run_owned(self, bytes: Option<u64>) -> Result<(), Capacity> {
        self.admit(bytes)?;
        self.domain()
            .run_owned
            .fetch_add(bytes.unwrap(), Ordering::Relaxed);
        Ok(())
    }
}
