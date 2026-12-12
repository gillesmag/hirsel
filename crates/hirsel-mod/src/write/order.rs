//! A retained link patches fixups in section order, while the wire orders
//! them by site. Remember only the permutation, never the fixup values.
use super::{Cow, Fixup};

#[derive(Clone, Debug, Default)]
pub(super) struct FixupOrder {
    pub text: Order,
    pub data: Order,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Order(Vec<usize>);

impl Order {
    pub fn sorted<'a>(&mut self, rows: &'a [Fixup]) -> Cow<'a, [Fixup]> {
        if rows.is_sorted_by_key(|row| row.site) {
            self.0.clear();
            return Cow::Borrowed(rows);
        }
        // Every operation preserves a permutation of 0..len. Including
        // the input index in the key gives stable ties even after a reorder.
        if self.0.len() != rows.len() {
            self.0.clear();
            self.0.extend(0..rows.len());
        }
        let key = |&i: &usize| (rows[i].site, i);
        if !self.0.is_sorted_by_key(key) {
            self.0.sort_unstable_by_key(key);
        }
        Cow::Owned(self.0.iter().map(|&i| rows[i]).collect())
    }
}
