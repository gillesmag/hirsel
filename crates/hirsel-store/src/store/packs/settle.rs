use super::Packs;
use crate::store::Shared;

impl Packs {
    pub fn settle(&mut self) {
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

    /// Drops resident pages while keeping unlinked packs mapped for in-flight readers.
    pub fn release_resident(&mut self) {
        if !self.listed {
            let _ = self.list();
        }
        for listed in &self.packs {
            listed.pack.release_resident();
        }
        self.drop_clean_pack_cache();
    }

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

pub fn settle_packs() {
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

pub fn release_resident_packs() {
    let open = Shared::open()
        .lock()
        .unwrap()
        .values()
        .filter_map(std::sync::Weak::upgrade)
        .collect::<Vec<_>>();
    for shared in open {
        if let Some(packs) = shared.packs.lock().unwrap().as_mut() {
            packs.release_resident();
        }
    }
}
