use super::*;

impl Ctx<'_> {
    pub(super) fn raise(
        &self,
        cause: RaiseCause,
        cleanup: Option<BlockId>,
        bi: usize,
    ) -> Result<(), Error> {
        self.fail(cleanup, true).map_err(Error::Invalid)?;
        match &cause {
            RaiseCause::Fail(a) => {
                self.place(*a).map_err(Error::Invalid)?;
            }
            RaiseCause::Assert {
                text, left, right, ..
            } => {
                self.place(*text).map_err(Error::Invalid)?;
                let left = self.place(*left).map_err(Error::Invalid)?;
                let right = self.place(*right).map_err(Error::Invalid)?;
                let shown = match left {
                    PlaceTy::Declared(ty) => self.m.types.get(ty.index()).is_some(),
                    PlaceTy::Value(ty) => matches!(ty, Ty::Scalar(_)),
                };
                need(shown && left == right, || {
                    format!("b{bi}: assert operands need one scalar or declared type")
                })
                .map_err(Error::Invalid)?;
            }
            RaiseCause::Unwrap(Some(a)) => {
                let PlaceTy::Declared(ty) = self.place(*a).map_err(Error::Invalid)? else {
                    return Err(Error::Invalid(format!(
                        "b{bi}: unwrap needs a Result place"
                    )));
                };
                let result = self.m.types.get(ty.index()).is_some_and(|shape| {
                    matches!(shape.repr, hirsel_core_layout::Repr::Own | hirsel_core_layout::Repr::Scoped)
                        && matches!(&shape.body, hirsel_core_layout::Body::Variant(cases)
                            if cases.len() == 2 && cases[0].name == "Ok" && cases[1].name == "Error" && cases[1].fields.len() == 1)
                });
                need(result, || format!("b{bi}: unwrap needs a Result place"))
                    .map_err(Error::Invalid)?;
            }
            RaiseCause::Capacity {
                requested,
                available,
            } => {
                self.is(*requested, Ty::Scalar(Scalar::U64))
                    .map_err(Error::Invalid)?;
                self.is(*available, Ty::Scalar(Scalar::U64))
                    .map_err(Error::Invalid)?;
            }
            RaiseCause::Unwrap(None) | RaiseCause::Bounds => {}
        }
        Ok(())
    }
}
