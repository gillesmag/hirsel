use super::*;

impl WorldSimFs {
    pub fn new(root_seed: u64) -> Self {
        Self {
            rng: derive_stream(DOMAIN_FS, &[&root_seed.to_le_bytes()]),
            mounts: BTreeMap::new(),
            next_handle: 1,
            dirs: BTreeMap::new(),
            files: BTreeMap::new(),
            listings: BTreeMap::new(),
            io_latency_ns: 0,
            delayed_ready: BTreeSet::new(),
            control_buffers: BTreeMap::new(),
        }
    }

    pub(super) fn alloc_handle(&mut self) -> u64 {
        let h = self.next_handle;
        self.next_handle += 1;
        h
    }

    pub fn create_mount(&mut self, mount_id: SimMountId) -> u64 {
        self.mounts.insert(mount_id, SimFsImage::new(mount_id));
        let root_handle = self.alloc_handle();
        self.dirs.insert(
            root_handle,
            SimDirHandle {
                mount: mount_id,
                inode: 0,
            },
        );
        root_handle
    }

    pub fn share_mount_root(&mut self, mount_id: SimMountId) -> Option<u64> {
        if !self.mounts.contains_key(&mount_id) {
            return None;
        }
        let h = self.alloc_handle();
        self.dirs.insert(
            h,
            SimDirHandle {
                mount: mount_id,
                inode: 0,
            },
        );
        Some(h)
    }

    pub fn mount(&self, id: SimMountId) -> Option<&SimFsImage> {
        self.mounts.get(&id)
    }

    pub fn mount_mut(&mut self, id: SimMountId) -> Option<&mut SimFsImage> {
        self.mounts.get_mut(&id)
    }

    pub fn mount_for_dir(&self, dir_handle: u64) -> Option<SimMountId> {
        self.dirs.get(&dir_handle).map(|d| d.mount)
    }

    pub fn mark_delayed_ready(&mut self, token: u64) {
        self.delayed_ready.insert(token);
    }

    pub fn crash(&mut self, mount_id: SimMountId) -> bool {
        let Some(img) = self.mounts.get_mut(&mount_id) else {
            return false;
        };
        img.crash(&mut self.rng);
        true
    }

    pub fn power_cut(&mut self, mount_id: SimMountId) -> bool {
        let Some(img) = self.mounts.get_mut(&mount_id) else {
            return false;
        };
        img.power_cut(&mut self.rng);
        true
    }

    pub fn rot(&mut self, mount_id: SimMountId) -> bool {
        let Some(img) = self.mounts.get_mut(&mount_id) else {
            return false;
        };
        img.rot(&mut self.rng)
    }

    pub fn mkdir(&mut self, dir_handle: u64, path: &[u8], now_world_ns: u64) -> Result<(), i32> {
        let dh = *self.dirs.get(&dir_handle).ok_or(libc::EBADF)?;
        let img = self.mounts.get_mut(&dh.mount).ok_or(libc::EBADF)?;
        let (parent, name) = img.resolve_parent(dh.inode, path)?;
        if img
            .inodes
            .get(&parent)
            .ok_or(libc::ENOENT)?
            .current()
            .names
            .contains_key(&name)
        {
            return Err(libc::EEXIST);
        }
        let inode = img.next_inode;
        img.next_inode += 1;
        let mtime = img.mtime(now_world_ns);
        let seq = img.next_seq();
        img.inodes.insert(inode, SimInode::new(inode, true, mtime));
        if let Some(p) = img.inodes.get_mut(&parent) {
            p.push_revision(seq, mtime).names.insert(name, inode);
        }
        Ok(())
    }

    pub fn open_dir(&mut self, dir_handle: u64, path: &[u8]) -> Result<u64, i32> {
        let dh = *self.dirs.get(&dir_handle).ok_or(libc::EBADF)?;
        let img = self.mounts.get(&dh.mount).ok_or(libc::EBADF)?;
        let inode = img.resolve_path(dh.inode, path)?;
        if !img.inodes.get(&inode).ok_or(libc::ENOENT)?.directory {
            return Err(libc::ENOTDIR);
        }
        let h = self.alloc_handle();
        self.dirs.insert(
            h,
            SimDirHandle {
                mount: dh.mount,
                inode,
            },
        );
        Ok(h)
    }

    pub fn open_file(
        &mut self,
        dir_handle: u64,
        path: &[u8],
        mode: u8,
        now_world_ns: u64,
    ) -> Result<u64, i32> {
        let dh = *self.dirs.get(&dir_handle).ok_or(libc::EBADF)?;
        let (readable, writable, create, trunc, append, excl, durable, direct) = match mode {
            0 | MODE_READ_DEVICE => (true, false, false, false, false, false, false, false),
            1 => (false, true, true, true, false, false, false, false),
            2 => (false, true, true, false, true, false, false, false),
            3 => (false, true, true, false, false, true, false, false),
            4 => (true, true, true, false, false, false, false, false),
            MODE_DURABLE => (false, true, true, true, false, false, true, false),
            MODE_DIRECT => (false, true, true, true, false, false, true, true),
            _ => return Err(libc::EINVAL),
        };
        let img = self.mounts.get_mut(&dh.mount).ok_or(libc::EBADF)?;
        let (parent, name) = img.resolve_parent(dh.inode, path)?;
        let existing = img
            .inodes
            .get(&parent)
            .ok_or(libc::ENOENT)?
            .current()
            .names
            .get(&name)
            .copied();

        let inode = match existing {
            Some(id) => {
                if excl {
                    return Err(libc::EEXIST);
                }
                let node = img.inodes.get(&id).ok_or(libc::ENOENT)?;
                if node.directory {
                    return Err(libc::EISDIR);
                }
                if trunc {
                    let seq = img.next_seq();
                    let mtime = img.mtime(now_world_ns);
                    if let Some(node) = img.inodes.get_mut(&id) {
                        let ver = node.push_revision(seq, mtime);
                        ver.image.truncate(0);
                        ver.truncated = true;
                    }
                    if img.record_io_events {
                        img.io_events.push(SimFsIoEvent::FileChanged(id));
                    }
                }
                id
            }
            None => {
                if !create {
                    return Err(libc::ENOENT);
                }
                let id = img.next_inode;
                img.next_inode += 1;
                let mtime = img.mtime(now_world_ns);
                let seq = img.next_seq();
                img.inodes.insert(id, SimInode::new(id, false, mtime));
                if let Some(p) = img.inodes.get_mut(&parent) {
                    p.push_revision(seq, mtime).names.insert(name, id);
                }
                id
            }
        };
        let handle = self.alloc_handle();
        self.files.insert(
            handle,
            SimOpenFile {
                mount: dh.mount,
                inode,
                readable,
                writable,
                append,
                durable,
                direct,
                cursor: 0,
            },
        );
        Ok(handle)
    }

    pub fn write_file(
        &mut self,
        file_handle: u64,
        offset: Option<u64>,
        bytes: &[u8],
        now_world_ns: u64,
    ) -> Result<usize, i32> {
        let mut open = *self.files.get(&file_handle).ok_or(libc::EBADF)?;
        if !open.writable {
            return Err(libc::EACCES);
        }
        let img = self.mounts.get_mut(&open.mount).ok_or(libc::EBADF)?;
        let site = img.next_site();
        if img.rot_rate_per_10k > 0 && (self.rng.choose(10_000) as u64) < img.rot_rate_per_10k {
            img.rot(&mut self.rng);
        }
        let fault = img.take_fault(site, !bytes.is_empty(), &mut self.rng);
        let current_size = img
            .inodes
            .get(&open.inode)
            .ok_or(libc::EBADF)?
            .current()
            .image
            .size(true);
        let at = if let Some(pos) = offset {
            pos
        } else if open.append {
            current_size
        } else {
            open.cursor
        };

        if fault == Some(SimFsFault::Eio) {
            if open.durable || open.direct {
                let old_bytes = img
                    .inodes
                    .get(&open.inode)
                    .ok_or(libc::EBADF)?
                    .current()
                    .image
                    .read(at, bytes.len(), true);
                let seq = img.next_seq();
                let mtime = img.mtime(now_world_ns);
                if let Some(node) = img.inodes.get_mut(&open.inode) {
                    node.push_revision(seq, mtime).image.write_both(at, bytes);
                }
                img.pending_durable.push(SimPendingWrite {
                    site,
                    inode: open.inode,
                    sequence: seq,
                    at,
                    len: bytes.len() as u64,
                    old_bytes,
                    old_size: current_size,
                });
            }
            img.emit_receipt(
                site,
                "write",
                open.inode,
                at,
                bytes.len() as u64,
                at,
                Some(SimFsFault::Eio),
                SimFsOutcome::Refused,
            );
            return Err(libc::EIO);
        }

        let seq = img.next_seq();
        let mtime = img.mtime(now_world_ns);
        let effect = match fault {
            Some(SimFsFault::Corrupt) if !bytes.is_empty() => {
                let off = self.rng.choose(bytes.len()) as u64;
                let bit = self.rng.choose(8) as u8;
                let flipped = bytes[off as usize] ^ (1u8 << (bit & 7));
                SimWriteEffect {
                    fault,
                    landed: at,
                    corruption: Some((off, flipped)),
                }
            }
            Some(SimFsFault::Misdirect) if !bytes.is_empty() => {
                let n = bytes.len() as u64;
                let landed = if at >= n && self.rng.choose(2) == 0 {
                    at - n
                } else {
                    at.saturating_add(n)
                };
                SimWriteEffect {
                    fault,
                    landed,
                    corruption: None,
                }
            }
            _ => SimWriteEffect {
                fault,
                landed: at,
                corruption: None,
            },
        };

        let mut whole_durable = false;
        if let Some(node) = img.inodes.get_mut(&open.inode) {
            node.push_revision(seq, mtime)
                .image
                .apply_write(at, bytes, effect);
            if open.durable || open.direct {
                whole_durable = node.commit_range(at, bytes, effect);
            }
        }

        if open.durable || open.direct {
            let write_end = at.saturating_add(bytes.len() as u64);
            img.pending_durable.retain(|p| {
                p.inode != open.inode
                    || (!whole_durable && (p.at < at || p.at.saturating_add(p.len) > write_end))
            });
        }
        if matches!(
            fault,
            Some(SimFsFault::Corrupt | SimFsFault::Misdirect | SimFsFault::LostWrite)
        ) {
            img.emit_receipt(
                site,
                "write",
                open.inode,
                at,
                bytes.len() as u64,
                effect.landed,
                fault,
                SimFsOutcome::Acknowledged,
            );
            if open.durable || open.direct {
                img.emit_receipt(
                    site,
                    "write",
                    open.inode,
                    at,
                    bytes.len() as u64,
                    effect.landed,
                    None,
                    SimFsOutcome::Persisted,
                );
            }
        }
        if img.record_io_events {
            img.io_events.push(SimFsIoEvent::FileChanged(open.inode));
            if whole_durable {
                img.io_events.push(SimFsIoEvent::FileSynced(open.inode));
            }
        }
        if offset.is_none() {
            open.cursor = at.saturating_add(bytes.len() as u64);
            self.files.insert(file_handle, open);
        }
        Ok(bytes.len())
    }

    pub fn read_file(
        &mut self,
        file_handle: u64,
        offset: Option<u64>,
        max_len: usize,
    ) -> Result<Vec<u8>, i32> {
        let mut open = *self.files.get(&file_handle).ok_or(libc::EBADF)?;
        if !open.readable {
            return Err(libc::EACCES);
        }
        let img = self.mounts.get_mut(&open.mount).ok_or(libc::EBADF)?;
        let site = img.next_site();
        if img.rot_rate_per_10k > 0 && (self.rng.choose(10_000) as u64) < img.rot_rate_per_10k {
            img.rot(&mut self.rng);
        }
        if img.take_fault(site, false, &mut self.rng) == Some(SimFsFault::Eio) {
            img.emit_receipt(
                site,
                "read",
                open.inode,
                offset.unwrap_or(open.cursor),
                max_len as u64,
                offset.unwrap_or(open.cursor),
                Some(SimFsFault::Eio),
                SimFsOutcome::Refused,
            );
            return Err(libc::EIO);
        }
        let at = offset.unwrap_or(open.cursor);
        let (data, intended, seq, damaged) = {
            let node = img.inodes.get(&open.inode).ok_or(libc::EBADF)?;
            let cur = node.current();
            let presented = cur.image.read(at, max_len, true);
            let intended = cur.image.read(at, max_len, false);
            let damaged = cur.image.is_damaged() && presented != intended;
            (presented, intended, cur.sequence, damaged)
        };
        let _ = intended;
        if damaged && img.reported_damaged.get(&open.inode).copied() != Some(seq) {
            img.reported_damaged.insert(open.inode, seq);
            img.emit_receipt(
                site,
                "read",
                open.inode,
                at,
                data.len() as u64,
                at,
                None,
                SimFsOutcome::DamagedRead,
            );
        }
        if img.record_io_events {
            img.io_events.push(SimFsIoEvent::FileRead {
                inode: open.inode,
                at,
                len: data.len() as u64,
            });
        }
        if offset.is_none() {
            open.cursor = at.saturating_add(data.len() as u64);
            self.files.insert(file_handle, open);
        }
        Ok(data)
    }

    pub fn sync_file(&mut self, file_handle: u64) -> Result<(), i32> {
        let open = *self.files.get(&file_handle).ok_or(libc::EBADF)?;
        let img = self.mounts.get_mut(&open.mount).ok_or(libc::EBADF)?;
        let site = img.next_site();
        let fault = img.take_fault(site, false, &mut self.rng);
        match fault {
            Some(SimFsFault::Eio) => {
                img.emit_receipt(
                    site,
                    "sync",
                    open.inode,
                    0,
                    0,
                    0,
                    Some(SimFsFault::Eio),
                    SimFsOutcome::Barrier(false),
                );
                return Err(libc::EIO);
            }
            Some(SimFsFault::SyncUnknown) => {
                let committed = self.rng.choose(2) == 1;
                if committed {
                    if let Some(node) = img.inodes.get_mut(&open.inode) {
                        node.settle();
                    }
                    img.pending_durable.retain(|p| p.inode != open.inode);
                }
                img.emit_receipt(
                    site,
                    "sync",
                    open.inode,
                    0,
                    0,
                    0,
                    Some(SimFsFault::SyncUnknown),
                    SimFsOutcome::Barrier(committed),
                );
                return Err(libc::EIO);
            }
            _ => {}
        }
        let damaged = if let Some(node) = img.inodes.get_mut(&open.inode) {
            node.settle();
            node.durable().image.is_damaged()
        } else {
            return Err(libc::EBADF);
        };
        img.pending_durable.retain(|p| p.inode != open.inode);
        if damaged {
            img.emit_receipt(
                site,
                "sync",
                open.inode,
                0,
                0,
                0,
                None,
                SimFsOutcome::Persisted,
            );
        }
        if img.record_io_events {
            img.io_events.push(SimFsIoEvent::FileSynced(open.inode));
        }
        Ok(())
    }

    pub fn sync_dir(&mut self, dir_handle: u64) -> Result<(), i32> {
        let dh = *self.dirs.get(&dir_handle).ok_or(libc::EBADF)?;
        let img = self.mounts.get_mut(&dh.mount).ok_or(libc::EBADF)?;
        let site = img.next_site();
        if img.take_fault(site, false, &mut self.rng) == Some(SimFsFault::Eio) {
            img.emit_receipt(
                site,
                "sync_dir",
                dh.inode,
                0,
                0,
                0,
                Some(SimFsFault::Eio),
                SimFsOutcome::Barrier(false),
            );
            return Err(libc::EIO);
        }
        let names = if let Some(node) = img.inodes.get_mut(&dh.inode) {
            node.settle();
            node.durable().names.clone()
        } else {
            return Err(libc::EBADF);
        };
        if img.record_io_events {
            img.io_events.push(SimFsIoEvent::DirectorySynced {
                inode: dh.inode,
                names,
            });
        }
        Ok(())
    }

    pub fn readdir(&self, dir_handle: u64, path: &[u8]) -> Result<Vec<(u8, Vec<u8>)>, i32> {
        let dh = *self.dirs.get(&dir_handle).ok_or(libc::EBADF)?;
        let img = self.mounts.get(&dh.mount).ok_or(libc::EBADF)?;
        let inode = img.resolve_path(dh.inode, path)?;
        let node = img.inodes.get(&inode).ok_or(libc::ENOENT)?;
        if !node.directory {
            return Err(libc::ENOTDIR);
        }
        let mut out = Vec::with_capacity(node.current().names.len());
        for (name, &child) in &node.current().names {
            let kind = if img.inodes.get(&child).is_some_and(|n| n.directory) {
                1u8
            } else {
                0u8
            };
            out.push((kind, name.clone()));
        }
        Ok(out)
    }

    pub fn remove(
        &mut self,
        dir_handle: u64,
        path: &[u8],
        recursive: bool,
        now_world_ns: u64,
    ) -> Result<(), i32> {
        let dh = *self.dirs.get(&dir_handle).ok_or(libc::EBADF)?;
        let img = self.mounts.get_mut(&dh.mount).ok_or(libc::EBADF)?;
        let (parent, name) = img.resolve_parent(dh.inode, path)?;
        let child = img
            .inodes
            .get(&parent)
            .ok_or(libc::ENOENT)?
            .current()
            .names
            .get(&name)
            .copied()
            .ok_or(libc::ENOENT)?;
        if !recursive
            && let Some(node) = img.inodes.get(&child)
            && node.directory
            && !node.current().names.is_empty()
        {
            return Err(libc::ENOTEMPTY);
        }
        let seq = img.next_seq();
        let mtime = img.mtime(now_world_ns);
        if let Some(p) = img.inodes.get_mut(&parent) {
            p.push_revision(seq, mtime).names.remove(&name);
        }
        Ok(())
    }

    pub fn rename(
        &mut self,
        dir_handle: u64,
        from_path: &[u8],
        to_path: &[u8],
        dir_only: bool,
        now_world_ns: u64,
    ) -> Result<(), i32> {
        let dh = *self.dirs.get(&dir_handle).ok_or(libc::EBADF)?;
        let img = self.mounts.get_mut(&dh.mount).ok_or(libc::EBADF)?;
        let (from_parent, from_name) = img.resolve_parent(dh.inode, from_path)?;
        let (to_parent, to_name) = img.resolve_parent(dh.inode, to_path)?;
        let child = img
            .inodes
            .get(&from_parent)
            .ok_or(libc::ENOENT)?
            .current()
            .names
            .get(&from_name)
            .copied()
            .ok_or(libc::ENOENT)?;
        let is_dir = img.inodes.get(&child).ok_or(libc::ENOENT)?.directory;
        if dir_only && !is_dir {
            return Err(libc::ENOTDIR);
        }
        let seq = img.next_seq();
        let mtime = img.mtime(now_world_ns);
        if from_parent == to_parent {
            if let Some(p) = img.inodes.get_mut(&from_parent) {
                let ver = p.push_revision(seq, mtime);
                ver.names.remove(&from_name);
                ver.names.insert(to_name, child);
            }
        } else {
            if let Some(p) = img.inodes.get_mut(&from_parent) {
                p.push_revision(seq, mtime).names.remove(&from_name);
            }
            if let Some(p) = img.inodes.get_mut(&to_parent) {
                p.push_revision(seq, mtime).names.insert(to_name, child);
            }
        }
        if img.record_io_events {
            let to_names = img
                .inodes
                .get(&to_parent)
                .map(|n| n.current().names.clone())
                .unwrap_or_default();
            img.io_events.push(SimFsIoEvent::Renamed {
                from_dir: from_parent,
                from_name,
                to_dir: to_parent,
                to_names,
            });
        }
        Ok(())
    }

    pub fn close_file(&mut self, file_handle: u64) -> Result<(), i32> {
        let open = self.files.remove(&file_handle).ok_or(libc::EBADF)?;
        if let Some(img) = self.mounts.get_mut(&open.mount)
            && let Some(node) = img.inodes.get_mut(&open.inode)
        {
            node.locks.remove(&file_handle);
        }
        Ok(())
    }

    /// # Safety
    /// `request` obeys the Hirsel `Provider::issue` / `resume` pinned buffer contract.
    pub unsafe fn handle_request(
        &mut self,
        request: &mut Request,
        token: u64,
        now_world_ns: u64,
        unit: Option<SimUnitId>,
    ) -> (Step, Option<SimFsScheduledOp>) {
        if self.io_latency_ns > 0
            && token != 0
            && !matches!(
                request.operation,
                CLOSE | CLOSE_ENTRIES | ZERO_EXTENSION | DIR_WINDOWS_BACKED
            )
            && !self.delayed_ready.remove(&token)
        {
            let mount = self
                .dirs
                .get(&request.handle)
                .map(|d| d.mount)
                .or_else(|| self.files.get(&request.handle).map(|f| f.mount))
                .unwrap_or(SimMountId(SimObjectId(0)));
            return (
                Step {
                    kind: STEP_PENDING,
                    ..Step::default()
                },
                Some(SimFsScheduledOp {
                    complete_at_ns: now_world_ns.saturating_add(self.io_latency_ns),
                    mount,
                    token,
                    unit,
                }),
            );
        }

        // SAFETY: caller upholds `Provider` pinned-buffer contract.
        let outcome = match unsafe { self.execute_sync(request, now_world_ns) } {
            Ok(out) => out,
            Err(errno) => Outcome {
                error: IoError::from_errno(errno),
                ..Outcome::default()
            },
        };
        (
            Step {
                outcome,
                ..Step::default()
            },
            None,
        )
    }

    unsafe fn execute_sync(
        &mut self,
        request: &mut Request,
        now_world_ns: u64,
    ) -> Result<Outcome, i32> {
        let mut out = Outcome::default();
        let path = if request.path_len == 0 {
            &[]
        } else {
            // SAFETY: pinned request path slice.
            unsafe { std::slice::from_raw_parts(request.path, request.path_len) }
        };
        match request.operation {
            OPEN => {
                if let Some(cmd) = path.strip_prefix(b"//sim-world-fs/") {
                    out.value = self.exec_control_open(request.handle, cmd)?;
                } else {
                    out.value = self.open_file(request.handle, path, request.mode, now_world_ns)?;
                }
            }
            OPEN_DIR => {
                out.value = self.open_dir(request.handle, path)?;
            }
            ENTRIES => {
                let entries = self.readdir(request.handle, path)?;
                let id = self.alloc_handle();
                self.listings.insert(id, SimListing { entries, cursor: 0 });
                out.value = id;
            }
            NEXT_ENTRIES => {
                let listing = self.listings.get_mut(&request.handle).ok_or(libc::EBADF)?;
                let header = ENTRY_RECORD_MAX - ENTRY_NAME_MAX;
                let mut len = request.buffer.len;
                let mut count = 0u64;
                while listing.cursor < listing.entries.len() {
                    let (kind, ref name) = listing.entries[listing.cursor];
                    let rec_len = header + name.len();
                    if request.buffer.capacity.saturating_sub(len) < rec_len {
                        break;
                    }
                    let name_len = u16::try_from(name.len()).map_err(|_| libc::ENAMETOOLONG)?;
                    // SAFETY: checked spare capacity in caller buffer.
                    unsafe {
                        let dst = request.buffer.data.add(len);
                        *dst = kind;
                        std::ptr::copy_nonoverlapping(
                            name_len.to_le_bytes().as_ptr(),
                            dst.add(1),
                            2,
                        );
                        std::ptr::copy_nonoverlapping(name.as_ptr(), dst.add(header), name.len());
                    }
                    len += rec_len;
                    listing.cursor += 1;
                    count += 1;
                }
                request.buffer.len = len;
                out.value = count;
            }
            CLOSE_ENTRIES => {
                self.listings.remove(&request.handle).ok_or(libc::EBADF)?;
            }
            STAT | STAT_FILE => {
                let (mount, inode) = if request.operation == STAT {
                    let dh = *self.dirs.get(&request.handle).ok_or(libc::EBADF)?;
                    let img = self.mounts.get(&dh.mount).ok_or(libc::EBADF)?;
                    let inode = img.resolve_path(dh.inode, path)?;
                    (dh.mount, inode)
                } else {
                    let f = *self.files.get(&request.handle).ok_or(libc::EBADF)?;
                    (f.mount, f.inode)
                };
                let img = self.mounts.get(&mount).ok_or(libc::EBADF)?;
                let node = img.inodes.get(&inode).ok_or(libc::ENOENT)?;
                let cur = node.current();
                out.kind = if node.directory { 1 } else { 0 };
                out.value = if node.directory {
                    0
                } else {
                    cur.image.size(true)
                };
                out.written = cur.modified_ns as u64;
                // SAFETY: STAT pins the caller's inode slot.
                if !unsafe { request.write_stat_inode(inode + 1) } {
                    return Err(libc::EINVAL);
                }
            }
            READ | READ_AT => {
                let offset = if request.operation == READ_AT {
                    // SAFETY: READ_AT carries pinned offset.
                    Some(unsafe { request.offset() })
                } else {
                    None
                };
                let spare = request.buffer.capacity.saturating_sub(request.buffer.len);
                let data = if let Some((buf, cursor)) =
                    self.control_buffers.get_mut(&request.handle)
                {
                    let start = offset.map_or(*cursor, |o| usize::try_from(o).unwrap_or(buf.len()));
                    let slice = if start >= buf.len() {
                        &[][..]
                    } else {
                        let end = start.saturating_add(spare).min(buf.len());
                        &buf[start..end]
                    };
                    if offset.is_none() {
                        *cursor = start.saturating_add(slice.len());
                    }
                    slice.to_vec()
                } else {
                    self.read_file(request.handle, offset, spare)?
                };
                if !data.is_empty() {
                    // SAFETY: `data.len() <= spare`.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            data.as_ptr(),
                            request.buffer.data.add(request.buffer.len),
                            data.len(),
                        );
                    }
                    request.buffer.len += data.len();
                }
                out.value = data.len() as u64;
            }
            WRITE | WRITE_AT => {
                let offset = if request.operation == WRITE_AT {
                    // SAFETY: WRITE_AT carries pinned offset.
                    Some(unsafe { request.offset() })
                } else {
                    None
                };
                let bytes = if request.buffer.len == 0 {
                    &[]
                } else {
                    // SAFETY: caller pins input bytes.
                    unsafe { std::slice::from_raw_parts(request.buffer.data, request.buffer.len) }
                };
                let n = self.write_file(request.handle, offset, bytes, now_world_ns)?;
                out.written = n as u64;
            }
            ZERO_AT => {
                // SAFETY: ZERO_AT pins offset and zero_len.
                let (at, len) = unsafe { (request.offset(), request.zero_len()) };
                let zeros = vec![0u8; usize::try_from(len).map_err(|_| libc::EFBIG)?];
                let n = self.write_file(request.handle, Some(at), &zeros, now_world_ns)?;
                out.written = n as u64;
            }
            CLOSE => {
                if self.control_buffers.remove(&request.handle).is_none() {
                    self.close_file(request.handle)?;
                }
            }
            TRY_LOCK | TRY_LOCK_SHARED | UNLOCK => {
                let open = *self.files.get(&request.handle).ok_or(libc::EBADF)?;
                let img = self.mounts.get_mut(&open.mount).ok_or(libc::EBADF)?;
                let node = img.inodes.get_mut(&open.inode).ok_or(libc::EBADF)?;
                match request.operation {
                    UNLOCK => {
                        node.locks.remove(&request.handle);
                        out.value = 1;
                    }
                    TRY_LOCK => {
                        let conflict = node.locks.keys().any(|&h| h != request.handle);
                        if conflict {
                            out.value = 0;
                        } else {
                            node.locks.insert(request.handle, true);
                            out.value = 1;
                        }
                    }
                    _ => {
                        let conflict = node
                            .locks
                            .iter()
                            .any(|(&h, &excl)| h != request.handle && excl);
                        if conflict {
                            out.value = 0;
                        } else {
                            node.locks.insert(request.handle, false);
                            out.value = 1;
                        }
                    }
                }
            }
            MKDIR => {
                self.mkdir(request.handle, path, now_world_ns)?;
            }
            REMOVE | REMOVE_TREE => {
                self.remove(
                    request.handle,
                    path,
                    request.operation == REMOVE_TREE,
                    now_world_ns,
                )?;
            }
            RENAME | RENAME_DIR => {
                let Some(sep) = path.iter().position(|&b| b == 0) else {
                    return Err(libc::EINVAL);
                };
                self.rename(
                    request.handle,
                    &path[..sep],
                    &path[sep + 1..],
                    request.operation == RENAME_DIR,
                    now_world_ns,
                )?;
            }
            MKDTEMP | MKSTEMP => {
                let dh = *self.dirs.get(&request.handle).ok_or(libc::EBADF)?;
                let img = self.mounts.get_mut(&dh.mount).ok_or(libc::EBADF)?;
                img.temp_counter += 1;
                let name = format!("sim-tmp-{}", img.temp_counter);
                let name_bytes = name.as_bytes();
                let spare = request.buffer.capacity.saturating_sub(request.buffer.len);
                if spare < name_bytes.len() {
                    return Err(libc::ENOBUFS);
                }
                if request.operation == MKDTEMP {
                    self.mkdir(request.handle, name_bytes, now_world_ns)?;
                    out.value = self.open_dir(request.handle, name_bytes)?;
                } else {
                    out.value = self.open_file(request.handle, name_bytes, 4, now_world_ns)?;
                }
                // SAFETY: checked spare capacity in caller buffer.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        name_bytes.as_ptr(),
                        request.buffer.data.add(request.buffer.len),
                        name_bytes.len(),
                    );
                }
                request.buffer.len += name_bytes.len();
            }
            SYNC => {
                self.sync_file(request.handle)?;
            }
            SYNC_DIR => {
                self.sync_dir(request.handle)?;
            }
            ZERO_EXTENSION => {
                out.value = 1;
            }
            DIR_WINDOWS_BACKED => {
                out.value = 0;
            }
            _ => return Err(libc::EINVAL),
        }
        Ok(out)
    }
}
