//! The sizes of a generation's packs, each stated once.
//!
//! A bounded cache's pack name is a fresh stamp and its file never changes
//! after the rename that installs it: a merge writes a new name and unlinks
//! its inputs. So a pack's size is read the first time a listing shows its
//! name and remembered while the name is listed. The listing itself is read
//! anew each time, so another process's publishes, merges and flips are seen
//! as they are on disk.
use super::{Packs, present};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;

/// A pack's size as one `stat` read it.
#[derive(Clone, Copy)]
pub(super) struct Size {
    /// Its file length.
    pub(super) len: u64,
    /// The bytes allocated to it.
    pub(super) allocated: u64,
}

impl Packs {
    /// The packs of `generation` with their sizes, oldest first. Names no
    /// longer listed, and generations older than the one before `generation`,
    /// are forgotten.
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

    /// The bytes allocated to `generation`'s packs.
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

/// The tier of a pack `len` bytes long: 0 below `TIER`, then one per
/// factor of `RATIO`.
pub(super) fn tier(len: u64) -> u32 {
    let mut tier = 0;
    let mut top = super::TIER;
    while len >= top {
        tier += 1;
        top = top.saturating_mul(super::RATIO);
    }
    tier
}
