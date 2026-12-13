use super::{Packs, present};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy)]
pub(super) struct Size {
    pub(super) len: u64,
    pub(super) allocated: u64,
}

impl Packs {
    pub(super) fn sized(&mut self, generation: u64) -> io::Result<Vec<(String, Size)>> {
        let stamps = self.stamps(generation)?;
        let mut known = std::mem::take(&mut self.sizes);
        let mut sized = Vec::with_capacity(stamps.len());
        for stamp in stamps {
            let size = match known.remove(&(generation, stamp.clone())) {
                Some(size) => size,
                None => match present(fs::metadata(self.path(generation, &stamp)))? {
                    Some(metadata) => Size {
                        len: metadata.len(),
                        allocated: metadata.blocks() * 512,
                    },
                    None => continue,
                },
            };
            sized.push((stamp, size));
        }
        known.retain(|&(listed, _), _| listed != generation && listed + 1 >= generation);
        known.extend(
            sized
                .iter()
                .map(|(stamp, size)| ((generation, stamp.clone()), *size)),
        );
        self.sizes = known;
        Ok(sized)
    }

    pub(in crate::store) fn allocated(&mut self, generation: u64) -> io::Result<u64> {
        Ok(self
            .sized(generation)?
            .iter()
            .map(|(_, size)| size.allocated)
            .sum())
    }

    pub(super) fn account_pack(&self, written_bytes: u64) -> io::Result<()> {
        if written_bytes > 0 {
            if self.root.file_name() == Some(std::ffi::OsStr::new(crate::store::PACKS))
                && let Some(store_root) = self.root.parent()
            {
                crate::store::collect::record_bytes(store_root, written_bytes)?;
            }
            self.drop_clean_pack_cache();
        }
        Ok(())
    }
}

pub(super) fn tier(len: u64) -> u32 {
    let mut tier = 0;
    let mut top = super::TIER;
    while len >= top {
        tier += 1;
        top = top.saturating_mul(super::RATIO);
    }
    tier
}
