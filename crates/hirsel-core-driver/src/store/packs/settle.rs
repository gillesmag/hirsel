//! Settling a worker's packs between requests: the pages a request read go
//! back to the file, and an unlinked pack no reader holds is unmapped.

use super::Packs;
use crate::store::Shared;

impl Packs {
    /// Between requests, when none reads a pack: return every mapped pack's
    /// resident pages, and unmap each unlinked pack whose bytes no reader
    /// still holds. A later read faults its pages back from the file.
    pub(crate) fn settle(&mut self) {
        for listed in &self.packs {
            listed.pack.release_resident();
        }
        let mut at = 0;
        let visible = self.visible;
        self.packs.retain(|listed| {
            at += 1;
            at <= visible || listed.pack.read_elsewhere()
        });
    }
}

/// Between requests: settle the packs of every store open in this process.
pub(crate) fn settle_packs() {
    let open = Shared::open()
        .lock()
        .unwrap()
        .values()
        .filter_map(std::sync::Weak::upgrade)
        .collect::<Vec<_>>();
    for shared in open {
        if let Some(packs) = shared.packs.lock().unwrap().as_mut() {
            packs.settle();
        }
    }
}
