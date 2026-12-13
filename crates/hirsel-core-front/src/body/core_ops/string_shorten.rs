//! `string.shorten`: lower a String's length in place, never past its current one.
use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn string_shorten(
        &mut self,
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<ValueId> {
        // A String's carrier is the List[u8] row's (stride 1, no bound).
        let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let header = vals[0]?;
        let new_len = vals[1]?;
        let cur_len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let fits = self.list_compare(CompareOp::Le, new_len, cur_len, n);
        self.require_invariant(fits, n);
        self.set_carrier_word(header, carrier, SeqWord::Len, new_len, n);
        None
    }
}
