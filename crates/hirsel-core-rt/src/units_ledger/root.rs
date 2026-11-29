use super::*;

impl UnitCtx {
    /// A model run root with `limit` bytes.
    pub(crate) fn root(limit: u64) -> UnitCtx {
        Self::root_as(limit, "U0")
    }

    /// A model run root labelled `label` (labels name balances and arrivals
    /// in test builds; elsewhere they are dropped).
    pub(crate) fn root_as(limit: u64, #[allow(unused)] label: &str) -> UnitCtx {
        #[cfg(test)]
        let mut u = UnitCtx::blank(label.into());
        #[cfg(not(test))]
        let mut u = UnitCtx::blank(String::new());
        let f = crate::limit::Scheduler::root(limit);
        #[cfg(test)]
        u.books
            .push((label.into(), Book::Root(unsafe { f.payer() })));
        u.funding = Some(f);
        u
    }
}
