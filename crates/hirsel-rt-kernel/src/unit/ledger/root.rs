use super::*;

impl UnitCtx {
    /// A model run root with `limit` bytes.
    pub fn root(make_funding: impl FnOnce() -> Funding) -> UnitCtx {
        Self::root_as(make_funding, "U0")
    }

    /// A model run root labelled `label` (labels name balances and arrivals
    /// in test builds; elsewhere they are dropped).
    pub fn root_as(
        make_funding: impl FnOnce() -> Funding,
        #[allow(unused)] label: &str,
    ) -> UnitCtx {
        #[cfg(feature = "unit-check")]
        let mut u = UnitCtx::blank(label.into(), Port::new());
        #[cfg(not(feature = "unit-check"))]
        let mut u = UnitCtx::blank(String::new(), Port::new());
        let f = make_funding();
        #[cfg(feature = "unit-check")]
        u.books
            .push((label.into(), Book::Root(unsafe { f.payer() })));
        u.retention().funding = Some(f);
        u
    }

    /// A model harness reads names on what reaches this unit and the model
    /// helpers it spawns afterwards. Language units are never named.
    #[cfg(feature = "unit-check")]
    pub fn name_arrivals(&self) {
        self.port.name_arrivals();
    }
}
