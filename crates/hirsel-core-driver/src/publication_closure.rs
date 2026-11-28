//! Exact membership for publication inventories. Each root kind derives its edges
//! using its own canonical decoder and binding rules.

use std::collections::BTreeMap;

pub(crate) const MAGIC: &[u8; 8] = b"HIRSCLOS";
pub(crate) const VERSION: u8 = 1;
pub(crate) const LIBRARY: u8 = 6;

pub(crate) struct ExactClosure<K>(BTreeMap<K, bool>);

impl<K: Copy + Ord> ExactClosure<K> {
    pub(crate) fn new(keys: impl IntoIterator<Item = K>) -> Self {
        Self(keys.into_iter().map(|key| (key, false)).collect())
    }

    /// Records a required key. None means the input inventory omitted it.
    /// A repeated reference is satisfied by the same row.
    pub(crate) fn require(&mut self, key: K) -> Option<bool> {
        Some(!std::mem::replace(self.0.get_mut(&key)?, true))
    }

    pub(crate) fn extra(&self) -> Option<K> {
        self.0
            .iter()
            .find_map(|(&key, &reached)| (!reached).then_some(key))
    }
}
