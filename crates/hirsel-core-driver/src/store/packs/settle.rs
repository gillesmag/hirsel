//! Settling a worker's packs between requests: the pages a request read go
//! back to the file, and an unlinked pack no reader holds is unmapped.

use super::Packs;
use crate::store::Shared;

impl Packs {
    /// Between requests, when none reads a pack: return every mapped pack's
    /// resident pages, drop clean page-cache pages of packs on disk, and unmap
    /// each unlinked pack whose bytes no reader still holds. A later read
    /// faults its pages back from the file.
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
        self.drop_clean_pack_cache();
    }

    /// Advise the kernel to drop clean page-cache pages of written pack files
    /// in the active and previous generations without syncing or unmapping.
    pub(crate) fn drop_clean_pack_cache(&self) {
        let Ok(generations) = self.generations() else {
            return;
        };
        for &generation in generations.iter().rev().take(2) {
            let Ok(entries) = std::fs::read_dir(self.generation(generation)) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "hpack")
                    && let Ok(file) = std::fs::File::open(&path)
                {
                    hirsel_host_tools::drop_page_cache(&file);
                }
            }
        }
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
