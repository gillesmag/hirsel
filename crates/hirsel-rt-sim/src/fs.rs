//! In-memory multi-mount crash-injectable simulated filesystem (`WorldSimFs`).

use crate::profile::{DOMAIN_FS, derive_stream};
use hirsel_core_ids::{
    dir_port::{ENTRY_NAME_MAX, ENTRY_RECORD_MAX},
    host_op::{
        CLOSE, CLOSE_ENTRIES, DIR_WINDOWS_BACKED, ENTRIES, MKDIR, MKDTEMP, MKSTEMP, MODE_DIRECT,
        MODE_DURABLE, MODE_READ_DEVICE, NEXT_ENTRIES, OPEN, OPEN_DIR, READ, READ_AT, REMOVE,
        REMOVE_TREE, RENAME, RENAME_DIR, STAT, STAT_FILE, SYNC, SYNC_DIR, TRY_LOCK,
        TRY_LOCK_SHARED, UNLOCK, WRITE, WRITE_AT, ZERO_AT, ZERO_EXTENSION,
    },
};
use hirsel_core_net::SplitMix64;
use hirsel_rt_kernel::{
    provider::{IoError, Outcome, Request, STEP_PENDING, Step},
    sim_hooks::{SimObjectId, SimUnitId},
};
use std::collections::{BTreeMap, BTreeSet};

mod libc {
    pub const ENOENT: i32 = 2;
    pub const EIO: i32 = 5;
    pub const EBADF: i32 = 9;
    pub const EACCES: i32 = 13;
    pub const EEXIST: i32 = 17;
    pub const ENOTDIR: i32 = 20;
    pub const EISDIR: i32 = 21;
    pub const EINVAL: i32 = 22;
    pub const EFBIG: i32 = 27;
    pub const ENAMETOOLONG: i32 = 36;
    pub const ENOTEMPTY: i32 = 39;
    pub const ENOBUFS: i32 = 105;
}

pub const SIM_SECTOR_BYTES: u64 = 4096;

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimMountId(pub SimObjectId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimFsFault {
    Eio,
    SyncUnknown,
    Corrupt,
    Misdirect,
    LostWrite,
    Rot,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimFsWriteFaults {
    pub corrupt: u64,
    pub misdirect: u64,
    pub lost_write: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimFsTear {
    pub candidates: Vec<(u64, u64)>,
    pub kept: Vec<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimFsOutcome {
    Refused,
    Barrier(bool),
    Acknowledged,
    DamagedRead,
    Persisted,
    Torn(SimFsTear),
    Rotted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimFsReceipt {
    pub mount: SimMountId,
    pub site: u64,
    pub op: &'static str,
    pub inode: u64,
    pub path: String,
    pub at: u64,
    pub len: u64,
    pub landed: u64,
    pub fault: Option<SimFsFault>,
    pub outcome: SimFsOutcome,
    pub sequence: u64,
    pub crashes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimNameChange {
    pub sequence: u64,
    pub from: Option<Vec<u8>>,
    pub to: Option<Vec<u8>>,
    pub kept: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimFsIoEvent {
    FileChanged(u64),
    FileRead {
        inode: u64,
        at: u64,
        len: u64,
    },
    FileSynced(u64),
    DirectorySynced {
        inode: u64,
        names: BTreeMap<Vec<u8>, u64>,
    },
    Renamed {
        from_dir: u64,
        from_name: Vec<u8>,
        to_dir: u64,
        to_names: BTreeMap<Vec<u8>, u64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimPendingWrite {
    pub site: u64,
    pub inode: u64,
    pub sequence: u64,
    pub at: u64,
    pub len: u64,
    pub old_bytes: Vec<u8>,
    pub old_size: u64,
}

/// Sparse 4096 B sector-paged file image with separate intended vs presented planes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimSectorImage {
    /// Intended bytes written by the application (sector index -> up to 4096 bytes).
    intended: BTreeMap<u64, Vec<u8>>,
    /// Presented bytes returned by disk reads (only populated for damaged/faulted sectors).
    presented: BTreeMap<u64, Vec<u8>>,
    pub intended_size: u64,
    pub presented_size: u64,
}

impl SimSectorImage {
    pub fn size(&self, disk: bool) -> u64 {
        if disk {
            self.presented_size
        } else {
            self.intended_size
        }
    }

    pub fn is_damaged(&self) -> bool {
        self.intended_size != self.presented_size || !self.presented.is_empty()
    }

    pub fn read(&self, at: u64, len: usize, disk: bool) -> Vec<u8> {
        let total = self.size(disk);
        let avail = total.saturating_sub(at).min(len as u64) as usize;
        let mut out = vec![0u8; avail];
        let mut pos = 0usize;
        while pos < avail {
            let cur = at + pos as u64;
            let sector = cur / SIM_SECTOR_BYTES;
            let offset = (cur % SIM_SECTOR_BYTES) as usize;
            let n = (avail - pos).min((SIM_SECTOR_BYTES as usize) - offset);
            let page = if disk {
                self.presented
                    .get(&sector)
                    .or_else(|| self.intended.get(&sector))
            } else {
                self.intended.get(&sector)
            };
            if let Some(bytes) = page {
                let stop = (offset + n).min(bytes.len());
                if offset < stop {
                    out[pos..pos + (stop - offset)].copy_from_slice(&bytes[offset..stop]);
                }
            }
            pos += n;
        }
        out
    }

    pub fn write_both(&mut self, at: u64, data: &[u8]) {
        self.write_plane(at, data, true, true);
    }

    pub fn write_intended_only(&mut self, at: u64, data: &[u8]) {
        self.write_plane(at, data, true, false);
    }

    pub fn write_presented_only(&mut self, at: u64, data: &[u8]) {
        self.write_plane(at, data, false, true);
    }

    fn write_plane(&mut self, at: u64, data: &[u8], touch_intended: bool, touch_presented: bool) {
        if data.is_empty() {
            return;
        }
        let end = at.saturating_add(data.len() as u64);
        let mut pos = 0usize;
        while pos < data.len() {
            let cur = at + pos as u64;
            let sector = cur / SIM_SECTOR_BYTES;
            let offset = (cur % SIM_SECTOR_BYTES) as usize;
            let n = (data.len() - pos).min((SIM_SECTOR_BYTES as usize) - offset);
            let chunk = &data[pos..pos + n];

            if touch_intended && touch_presented {
                let page = self.intended.entry(sector).or_default();
                place_in_sector(page, offset, chunk);
                if let Some(pres) = self.presented.get_mut(&sector) {
                    place_in_sector(pres, offset, chunk);
                    if sectors_equal(page, pres) {
                        self.presented.remove(&sector);
                    }
                }
            } else if touch_intended {
                if !self.presented.contains_key(&sector) {
                    let existing = self.intended.get(&sector).cloned().unwrap_or_default();
                    self.presented.insert(sector, existing);
                }
                let page = self.intended.entry(sector).or_default();
                place_in_sector(page, offset, chunk);
                if let Some(pres) = self.presented.get(&sector)
                    && sectors_equal(page, pres)
                {
                    self.presented.remove(&sector);
                }
            } else if touch_presented {
                let base = self
                    .presented
                    .remove(&sector)
                    .or_else(|| self.intended.get(&sector).cloned())
                    .unwrap_or_default();
                let mut pres = base;
                place_in_sector(&mut pres, offset, chunk);
                let intended = self.intended.get(&sector);
                let repaired = intended.is_some_and(|p| sectors_equal(p, &pres))
                    || (intended.is_none() && pres.iter().all(|&b| b == 0));
                if !repaired {
                    self.presented.insert(sector, pres);
                }
            }
            pos += n;
        }
        if touch_intended {
            self.intended_size = self.intended_size.max(end);
        }
        if touch_presented {
            self.presented_size = self.presented_size.max(end);
        }
    }

    pub fn truncate(&mut self, new_size: u64) {
        self.intended_size = new_size;
        self.presented_size = new_size;
        let last_sector = new_size / SIM_SECTOR_BYTES;
        let rem = (new_size % SIM_SECTOR_BYTES) as usize;
        for map in [&mut self.intended, &mut self.presented] {
            map.retain(|&s, _| s < last_sector || (s == last_sector && rem > 0));
            if rem > 0
                && let Some(page) = map.get_mut(&last_sector)
                && page.len() > rem
            {
                page.truncate(rem);
            }
        }
    }

    pub fn flip_presented_bit(&mut self, at: u64, bit: u8) {
        let old = self.read(at, 1, true).first().copied().unwrap_or(0);
        let flipped = old ^ (1u8 << (bit & 7));
        self.write_presented_only(at, &[flipped]);
    }

    pub(super) fn apply_write(&mut self, at: u64, bytes: &[u8], effect: SimWriteEffect) {
        match effect.fault {
            Some(SimFsFault::Corrupt) if !bytes.is_empty() => {
                self.write_both(at, bytes);
                if let Some((off, flipped)) = effect.corruption {
                    self.write_presented_only(at + off, &[flipped]);
                }
            }
            Some(SimFsFault::Misdirect) if !bytes.is_empty() => {
                self.write_intended_only(at, bytes);
                self.write_presented_only(effect.landed, bytes);
            }
            Some(SimFsFault::LostWrite) if !bytes.is_empty() => {
                self.write_intended_only(at, bytes);
            }
            _ => {
                self.write_both(at, bytes);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SimWriteEffect {
    pub fault: Option<SimFsFault>,
    pub landed: u64,
    pub corruption: Option<(u64, u8)>,
}

fn place_in_sector(page: &mut Vec<u8>, offset: usize, chunk: &[u8]) {
    let end = offset + chunk.len();
    if page.len() < end {
        page.resize(end, 0);
    }
    page[offset..end].copy_from_slice(chunk);
}

fn sectors_equal(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let ab = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        if ab != bb {
            return false;
        }
    }
    true
}

/// One historical version of an inode (`history[0]` = durable, `history.last()` = live).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimInodeVersion {
    pub sequence: u64,
    pub modified_ns: i64,
    pub image: SimSectorImage,
    pub truncated: bool,
    pub names: BTreeMap<Vec<u8>, u64>,
}

#[derive(Clone, Debug)]
pub struct SimInode {
    pub id: u64,
    pub directory: bool,
    pub history: Vec<SimInodeVersion>,
    pub locks: BTreeMap<u64, bool>,
}

impl SimInode {
    fn new(id: u64, directory: bool, modified_ns: i64) -> Self {
        Self {
            id,
            directory,
            history: vec![SimInodeVersion {
                sequence: 0,
                modified_ns,
                image: SimSectorImage::default(),
                truncated: false,
                names: BTreeMap::new(),
            }],
            locks: BTreeMap::new(),
        }
    }

    pub fn current(&self) -> &SimInodeVersion {
        #[expect(clippy::unwrap_used, reason = "every inode retains >= 1 version")]
        self.history.last().unwrap()
    }

    pub fn durable(&self) -> &SimInodeVersion {
        &self.history[0]
    }

    fn push_revision(&mut self, sequence: u64, modified_ns: i64) -> &mut SimInodeVersion {
        let mut next = self.current().clone();
        next.sequence = sequence;
        next.modified_ns = modified_ns;
        next.truncated = false;
        self.history.push(next);
        #[expect(clippy::unwrap_used, reason = "pushed revision is present")]
        self.history.last_mut().unwrap()
    }

    fn settle(&mut self) {
        let mut latest = self.current().clone();
        latest.truncated = false;
        self.history.clear();
        self.history.push(latest);
    }

    fn commit_range(&mut self, at: u64, bytes: &[u8], effect: SimWriteEffect) -> bool {
        let latest = self.history.len() - 1;
        if latest == 0 {
            self.history[0].truncated = false;
            return true;
        }
        let mut first = latest - 1;
        while first > 0 && !self.history[first].truncated {
            first -= 1;
        }
        if first == latest - 1 {
            let mut saved = self.history.swap_remove(latest);
            saved.truncated = false;
            self.history.clear();
            self.history.push(saved);
            return true;
        }
        for ver in &mut self.history[..first] {
            ver.image = SimSectorImage::default();
            ver.truncated = false;
        }
        self.history[first].truncated = false;
        let modified_ns = self.history[latest].modified_ns;
        for ver in &mut self.history[..latest] {
            ver.image.apply_write(at, bytes, effect);
            ver.modified_ns = modified_ns;
        }
        self.history.truncate(latest);
        false
    }
}

pub struct SimFsImage {
    pub mount_id: SimMountId,
    inodes: BTreeMap<u64, SimInode>,
    next_inode: u64,
    pub sequence: u64,
    pub crashes: u64,
    pub site_counter: u64,
    pub pending_durable: Vec<SimPendingWrite>,
    pub scripted_faults: BTreeMap<u64, SimFsFault>,
    pub write_faults: SimFsWriteFaults,
    pub rot_rate_per_10k: u64,
    pub receipts: Vec<SimFsReceipt>,
    pub torn_writes: Vec<SimFsReceipt>,
    pub name_changes: Vec<SimNameChange>,
    pub io_events: Vec<SimFsIoEvent>,
    pub record_io_events: bool,
    pub use_virtual_mtime: bool,
    reported_damaged: BTreeMap<u64, u64>,
    temp_counter: u64,
}

mod control;
mod image;
mod ops;

#[derive(Clone, Copy, Debug)]
struct SimDirHandle {
    mount: SimMountId,
    inode: u64,
}

#[derive(Clone, Copy, Debug)]
struct SimOpenFile {
    mount: SimMountId,
    inode: u64,
    readable: bool,
    writable: bool,
    append: bool,
    durable: bool,
    direct: bool,
    cursor: u64,
}

#[derive(Clone, Debug)]
struct SimListing {
    entries: Vec<(u8, Vec<u8>)>,
    cursor: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimFsScheduledOp {
    pub complete_at_ns: u64,
    pub mount: SimMountId,
    pub token: u64,
    pub unit: Option<SimUnitId>,
}

pub struct WorldSimFs {
    rng: SplitMix64,
    mounts: BTreeMap<SimMountId, SimFsImage>,
    next_handle: u64,
    dirs: BTreeMap<u64, SimDirHandle>,
    files: BTreeMap<u64, SimOpenFile>,
    listings: BTreeMap<u64, SimListing>,
    pub io_latency_ns: u64,
    delayed_ready: BTreeSet<u64>,
    control_buffers: BTreeMap<u64, (Vec<u8>, usize)>,
}
