use super::*;

type DirEdit = (u64, u64, Vec<u8>, Option<u64>, Option<u64>);

impl SimFsImage {
    pub fn new(mount_id: SimMountId) -> Self {
        let mut inodes = BTreeMap::new();
        inodes.insert(0, SimInode::new(0, true, 0));
        Self {
            mount_id,
            inodes,
            next_inode: 1,
            sequence: 0,
            crashes: 0,
            site_counter: 0,
            pending_durable: Vec::new(),
            scripted_faults: BTreeMap::new(),
            write_faults: SimFsWriteFaults::default(),
            rot_rate_per_10k: 0,
            receipts: Vec::new(),
            torn_writes: Vec::new(),
            name_changes: Vec::new(),
            io_events: Vec::new(),
            record_io_events: true,
            use_virtual_mtime: true,
            reported_damaged: BTreeMap::new(),
            temp_counter: 0,
        }
    }

    pub fn inode(&self, id: u64) -> Option<&SimInode> {
        self.inodes.get(&id)
    }

    pub fn inodes(&self) -> &BTreeMap<u64, SimInode> {
        &self.inodes
    }

    pub(super) fn mtime(&self, now_world_ns: u64) -> i64 {
        if self.use_virtual_mtime {
            now_world_ns.min(i64::MAX as u64) as i64
        } else {
            0
        }
    }

    pub(super) fn next_seq(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    pub(super) fn next_site(&mut self) -> u64 {
        let s = self.site_counter;
        self.site_counter += 1;
        s
    }

    pub(super) fn take_fault(
        &mut self,
        site: u64,
        is_write: bool,
        rng: &mut SplitMix64,
    ) -> Option<SimFsFault> {
        if let Some(f) = self.scripted_faults.remove(&site) {
            return Some(f);
        }
        if is_write {
            let total = self
                .write_faults
                .corrupt
                .saturating_add(self.write_faults.misdirect)
                .saturating_add(self.write_faults.lost_write);
            if total > 0 {
                let draw = rng.choose(10_000) as u64;
                if draw < self.write_faults.corrupt {
                    return Some(SimFsFault::Corrupt);
                }
                if draw < self.write_faults.corrupt + self.write_faults.misdirect {
                    return Some(SimFsFault::Misdirect);
                }
                if draw < total {
                    return Some(SimFsFault::LostWrite);
                }
            }
        }
        None
    }

    pub(super) fn node_path(&self, target: u64) -> String {
        if target == 0 {
            return "/".to_owned();
        }
        fn walk(image: &SimFsImage, dir: u64, target: u64, prefix: &str) -> Option<String> {
            let node = image.inodes.get(&dir)?;
            for (name, &child) in &node.current().names {
                let seg = String::from_utf8_lossy(name);
                let path = if prefix == "/" {
                    format!("/{seg}")
                } else {
                    format!("{prefix}/{seg}")
                };
                if child == target {
                    return Some(path);
                }
                if image.inodes.get(&child).is_some_and(|n| n.directory)
                    && let Some(found) = walk(image, child, target, &path)
                {
                    return Some(found);
                }
            }
            None
        }
        walk(self, 0, target, "/").unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_receipt(
        &mut self,
        site: u64,
        op: &'static str,
        inode: u64,
        at: u64,
        len: u64,
        landed: u64,
        fault: Option<SimFsFault>,
        outcome: SimFsOutcome,
    ) {
        let path = self.node_path(inode);
        self.receipts.push(SimFsReceipt {
            mount: self.mount_id,
            site,
            op,
            inode,
            path,
            at,
            len,
            landed,
            fault,
            outcome,
            sequence: self.sequence,
            crashes: self.crashes,
        });
    }

    pub(super) fn resolve_parent(&self, base_dir: u64, path: &[u8]) -> Result<(u64, Vec<u8>), i32> {
        let parts = parse_relative_path(path)?;
        let Some((leaf, parents)) = parts.split_last() else {
            return Err(libc::EINVAL);
        };
        let mut dir = base_dir;
        for seg in parents {
            let node = self.inodes.get(&dir).ok_or(libc::ENOENT)?;
            if !node.directory {
                return Err(libc::ENOTDIR);
            }
            dir = *node.current().names.get(*seg).ok_or(libc::ENOENT)?;
        }
        let parent = self.inodes.get(&dir).ok_or(libc::ENOENT)?;
        if !parent.directory {
            return Err(libc::ENOTDIR);
        }
        Ok((dir, leaf.to_vec()))
    }

    pub(super) fn resolve_path(&self, base_dir: u64, path: &[u8]) -> Result<u64, i32> {
        if path.is_empty() || path == b"." {
            return Ok(base_dir);
        }
        let (parent, leaf) = self.resolve_parent(base_dir, path)?;
        let dir = self.inodes.get(&parent).ok_or(libc::ENOENT)?;
        dir.current().names.get(&leaf).copied().ok_or(libc::ENOENT)
    }

    pub fn rot(&mut self, rng: &mut SplitMix64) -> bool {
        let mut named_files: Vec<(u64, u64)> = Vec::new();
        let mut total_bytes = 0u64;
        for (&id, node) in &self.inodes {
            if !node.directory && !self.node_path(id).is_empty() {
                let sz = node.durable().image.size(true);
                if sz > 0 {
                    named_files.push((id, sz));
                    total_bytes = total_bytes.saturating_add(sz);
                }
            }
        }
        if total_bytes == 0 {
            return false;
        }
        let mut at = rng.choose(total_bytes as usize) as u64;
        let bit = rng.choose(8) as u8;
        for (id, sz) in named_files {
            if at >= sz {
                at -= sz;
                continue;
            }
            if let Some(node) = self.inodes.get_mut(&id) {
                for ver in &mut node.history {
                    ver.image.flip_presented_bit(at, bit);
                }
            }
            self.reported_damaged.remove(&id);
            let site = self.site_counter;
            self.emit_receipt(
                site,
                "rot",
                id,
                at,
                1,
                at,
                Some(SimFsFault::Rot),
                SimFsOutcome::Rotted,
            );
            return true;
        }
        false
    }

    pub fn crash(&mut self, rng: &mut SplitMix64) {
        let cut = rng.choose((self.sequence + 1) as usize) as u64;
        self.apply_crash_cut(cut, false, rng);
    }

    pub fn power_cut(&mut self, rng: &mut SplitMix64) {
        self.apply_crash_cut(0, true, rng);
    }

    pub(super) fn apply_crash_cut(&mut self, cut: u64, strict_durable: bool, rng: &mut SplitMix64) {
        let pending = std::mem::take(&mut self.pending_durable);
        self.torn_writes.clear();
        self.name_changes.clear();

        let mut dir_edits: Vec<DirEdit> = Vec::new();
        let inode_ids: Vec<u64> = self.inodes.keys().copied().collect();
        for id in inode_ids {
            let Some(node) = self.inodes.get_mut(&id) else {
                continue;
            };
            node.locks.clear();
            let at_idx = if strict_durable {
                0
            } else {
                let mut ix = node.history.len() - 1;
                while ix > 0 && node.history[ix].sequence > cut {
                    ix -= 1;
                }
                ix
            };

            if node.directory {
                for k in 1..=at_idx {
                    let prev = &node.history[k - 1].names;
                    let curr = &node.history[k].names;
                    let seq = node.history[k].sequence;
                    let mut all_names = BTreeSet::new();
                    all_names.extend(prev.keys().cloned());
                    all_names.extend(curr.keys().cloned());
                    for name in all_names {
                        let before = prev.get(&name).copied();
                        let after = curr.get(&name).copied();
                        if before != after {
                            dir_edits.push((seq, id, name, before, after));
                        }
                    }
                }
                let durable = node.history[0].clone();
                node.history.clear();
                node.history.push(durable);
            } else {
                let mut at_idx = at_idx;
                let mut torn_receipts = Vec::new();
                for p in pending.iter().filter(|p| p.inode == id) {
                    if let Some(tear) = apply_torn_sectors(&mut node.history, p, &mut at_idx, rng) {
                        torn_receipts.push((p.site, p.at, p.len, p.sequence, tear));
                    }
                }
                let mut chosen = node.history[at_idx].clone();
                chosen.truncated = false;
                node.history.clear();
                node.history.push(chosen);
                for (site, at, len, sequence, tear) in torn_receipts {
                    let receipt = SimFsReceipt {
                        mount: self.mount_id,
                        site,
                        op: "write",
                        inode: id,
                        path: String::new(),
                        at,
                        len,
                        landed: at,
                        fault: None,
                        outcome: SimFsOutcome::Torn(tear),
                        sequence,
                        crashes: self.crashes,
                    };
                    self.torn_writes.push(receipt.clone());
                    self.receipts.push(receipt);
                }
            }
        }

        if !dir_edits.is_empty() && !strict_durable {
            dir_edits.sort_by_key(|e| e.0);
            let mode = rng.choose(3);
            let mut from = 0usize;
            while from < dir_edits.len() {
                let seq = dir_edits[from].0;
                let mut to = from + 1;
                while to < dir_edits.len() && dir_edits[to].0 == seq {
                    to += 1;
                }
                let want = match mode {
                    0 => false,
                    1 => true,
                    _ => rng.choose(2) == 1,
                };
                let applied = want && self.try_apply_name_group(&dir_edits[from..to]);
                let mut removed_name = None;
                let mut added_name = None;
                for (_, _, name, before, after) in &dir_edits[from..to] {
                    if before.is_some() && after.is_none() {
                        removed_name = Some(name.clone());
                    } else if after.is_some() {
                        added_name = Some(name.clone());
                    }
                }
                self.name_changes.push(SimNameChange {
                    sequence: seq,
                    from: removed_name,
                    to: added_name,
                    kept: applied,
                });
                from = to;
            }
        }
        let torn_paths: Vec<String> = self
            .torn_writes
            .iter()
            .map(|r| self.node_path(r.inode))
            .collect();
        let receipt_start = self.receipts.len().saturating_sub(torn_paths.len());
        for (i, path) in torn_paths.into_iter().enumerate() {
            self.torn_writes[i].path = path.clone();
            if let Some(r) = self.receipts.get_mut(receipt_start + i) {
                r.path = path;
            }
        }
        self.crashes += 1;
        self.reported_damaged.clear();
    }

    pub(super) fn try_apply_name_group(&mut self, group: &[DirEdit]) -> bool {
        for &(_, dir, ref name, before, _) in group {
            let cur = self
                .inodes
                .get(&dir)
                .and_then(|n| n.history[0].names.get(name).copied());
            if cur != before {
                return false;
            }
        }
        for &(_, dir, ref name, _, after) in group {
            if let Some(node) = self.inodes.get_mut(&dir) {
                match after {
                    Some(child) => {
                        node.history[0].names.insert(name.clone(), child);
                    }
                    None => {
                        node.history[0].names.remove(name);
                    }
                }
            }
        }
        true
    }
}

fn apply_torn_sectors(
    history: &mut [SimInodeVersion],
    p: &SimPendingWrite,
    at_idx: &mut usize,
    rng: &mut SplitMix64,
) -> Option<SimFsTear> {
    if p.len == 0 {
        return None;
    }
    let mut j = history.len() - 1;
    while j > 0 && history[j].sequence != p.sequence {
        j -= 1;
    }
    if j == 0 {
        return None;
    }
    *at_idx = (*at_idx).min(j - 1);

    let start_sector = p.at / SIM_SECTOR_BYTES;
    let end_byte = p.at.saturating_add(p.len);
    let end_sector = (end_byte - 1) / SIM_SECTOR_BYTES;
    let mut candidates = Vec::new();
    let mut kept = Vec::new();

    {
        let before = &history[j - 1].image;
        let after = &history[j].image;
        for sector in start_sector..=end_sector {
            let s_start = (sector * SIM_SECTOR_BYTES).max(p.at);
            let s_end = ((sector + 1) * SIM_SECTOR_BYTES)
                .min(end_byte)
                .min(after.size(false));
            if s_end <= s_start {
                continue;
            }
            let s_len = s_end - s_start;
            let before_slice = before.read(s_start, s_len as usize, false);
            let after_slice = after.read(s_start, s_len as usize, false);
            let differs = s_end > before.size(false) || after_slice != before_slice;
            if !differs {
                continue;
            }
            candidates.push((s_start, s_len));
            if rng.choose(2) == 1 {
                kept.push((s_start, s_len));
            }
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let source = history[j].image.clone();
    let base = &mut history[*at_idx].image;
    let split = source.is_damaged();
    for &(s_start, s_len) in &kept {
        let intended = source.read(s_start, s_len as usize, false);
        if split {
            let presented = source.read(s_start, s_len as usize, true);
            base.write_intended_only(s_start, &intended);
            base.write_presented_only(s_start, &presented);
        } else {
            base.write_both(s_start, &intended);
        }
    }
    Some(SimFsTear { candidates, kept })
}

pub(super) fn parse_relative_path(path: &[u8]) -> Result<Vec<&[u8]>, i32> {
    if path.is_empty() || path[0] == b'/' || path.contains(&0) {
        return Err(libc::EINVAL);
    }
    let mut parts = Vec::new();
    for seg in path.split(|&b| b == b'/') {
        if seg.is_empty() || seg == b"." {
            continue;
        }
        if seg == b".." {
            return Err(libc::EACCES);
        }
        if seg.len() > ENTRY_NAME_MAX {
            return Err(libc::ENAMETOOLONG);
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err(libc::EINVAL);
    }
    Ok(parts)
}
