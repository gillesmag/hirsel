//! Copying one module into the open cohort (PACK-4 steps 2 to 4.1).

use super::retire::Retire;
use super::table::{DataRow, Owner};
use super::{
    Cohort, ContentHash, Image, ImageEntries, Loader, Refusal, Shared, Slab, State, TARGET, WINDOW,
    Window, fixup, host,
};
use hirsel_mod::Module;
use host::Access;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::time::Instant;

struct Room<'a> {
    shared: &'a Shared,
    slab: &'a mut Slab,
    before: Option<(usize, usize)>,
    written: Option<(usize, usize, usize, usize)>,
    cohort: u64,
    leads: bool,
    kept: bool,
}

impl Drop for Room<'_> {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        if let Some((at, owned, words, data_len)) = self.written {
            self.shared.trap(at, at + owned);
            if data_len > 0 {
                let d = self.shared.data(words);
                // SAFETY: `place` gave this install exclusive access to `[d, d + data_len)`
                // inside the writable data window, and the slab lock is still held.
                host::write(&mut || unsafe {
                    std::ptr::write_bytes(d as *mut u8, 0, data_len);
                });
            }
        }
        let start = if self.leads {
            self.slab.open = None;
            let mine = self.slab.cohorts.remove(&self.cohort);
            mine.map(|mine| (mine.text.0, mine.data.0))
        } else {
            self.before
        };
        if let (Some(window), Some(start)) = (&mut self.slab.window, start) {
            (window.text.0, window.data.0) = start;
        }
    }
}

impl Shared {
    fn place(
        &self,
        slab: &mut Slab,
        text: (usize, usize),
        data: (usize, usize),
    ) -> Option<(usize, usize, u64)> {
        for _ in 0..2 {
            if let Some((free, ends)) = slab
                .window
                .as_ref()
                .map(|w| ((w.text.0, w.data.0), (w.text.1, w.data.1)))
            {
                let at = (
                    free.0.next_multiple_of(text.1),
                    free.1.next_multiple_of(data.1),
                );
                if at.0 + text.0 <= ends.0 && at.1 + data.0 <= ends.1 {
                    let id = match slab.open {
                        Some(id) => id,
                        None => {
                            let id = slab.next;
                            slab.next += 1;
                            slab.open = Some(id);
                            slab.cohorts.insert(
                                id,
                                Cohort {
                                    text: (free.0, free.0),
                                    data: (free.1, free.1),
                                    state: State::Open,
                                    first: Instant::now(),
                                    live: 0,
                                    bytes: 0,
                                    retired: 0,
                                    images: Vec::new(),
                                    data_owners: Vec::new(),
                                    unsynchronized: Vec::new(),
                                },
                            );
                            id
                        }
                    };
                    #[cfg(target_arch = "aarch64")]
                    self.trap(free.0, at.0);
                    let window = slab.window.as_mut().unwrap();
                    (window.text.0, window.data.0) = (at.0 + text.0, at.1 + data.0);
                    return Some((at.0, at.1, id));
                }
                self.close(slab);
            }
            let (code, words) = (self.pages(text.0), self.pages(data.0));
            let code = slab.text.take(code, code.max(WINDOW))?;
            let words = slab.data.take(words, words.max(WINDOW));
            let words = words.filter(|words| {
                // A refused run is still closed, so it goes back with the text run.
                let open = host::protect(self.data(words.0), words.1, Access::Write).is_ok();
                if !open {
                    slab.data.give(words.0, words.1);
                }
                open
            });
            let Some(words) = words else {
                slab.text.give(code.0, code.1);
                return None;
            };
            // Both runs start on page boundaries and fit the first image. That image
            // fills its prefix or re-traps it on refusal. Trap the suffix here once
            // so x86 alignment gaps and publication padding can leave it alone.
            #[cfg(target_arch = "x86_64")]
            self.trap(code.0 + text.0, code.0 + code.1);
            slab.window = Some(Window {
                text: (code.0, code.0 + code.1),
                data: (words.0, words.0 + words.1),
            });
        }
        None
    }
}

impl Loader {
    pub(super) fn install(
        &self,
        slab: &mut Slab,
        module: &Module<'_>,
        digest: ContentHash,
        private_runner_row: Option<u32>,
    ) -> Result<Arc<Image>, Refusal> {
        let shared = &*self.0;
        let config = &shared.config;
        let cause_owner_row = hirsel_mod::row("hirsel_core_cause_owner");
        // Row `r`'s slot is the data word at `8 * r`.
        let mut slots = Vec::with_capacity(module.imports().len());
        for row in module.imports() {
            slots.push((row, (config.row)(row).ok_or(Refusal::Import(row))?));
        }
        let descriptions = super::descriptors::directory(module)?;
        let bindable = super::descriptors::bindable(module)?;
        let aligns = (
            module.header.text_align as usize,
            module.header.data_align as usize,
        );
        if !aligns.0.is_power_of_two()
            || !aligns.1.is_power_of_two()
            || aligns.0.max(aligns.1) > shared.page
        {
            return Err(Refusal::Unsupported);
        }
        let src_text = module.text();
        let src_data = module.data();
        let logical = src_text.len();
        let data_len = src_data.len();
        let bytes = (logical + data_len) as u64;
        if slab.installed + bytes > config.installed_bytes {
            return Err(Refusal::Capacity);
        }
        #[cfg(target_arch = "aarch64")]
        let owned = logical.next_multiple_of(4);
        #[cfg(target_arch = "x86_64")]
        let owned = logical;
        let before = slab
            .window
            .as_ref()
            .map(|window| (window.text.0, window.data.0));
        let opened = slab.open;
        let (at, words, cohort) = shared
            .place(slab, (owned, aligns.0), (data_len, aligns.1))
            .ok_or(Refusal::Capacity)?;
        let mut room = Room {
            shared,
            before,
            written: None,
            cohort,
            leads: slab.open != opened,
            kept: false,
            slab,
        };
        let (t, d) = (shared.text(at), shared.data(words));
        let writer_text = (shared.writer + at) as *mut u8;
        let data_ptr = d as *mut u8;
        room.written = Some((at, owned, words, data_len));
        host::populate_writer(writer_text as usize, logical);
        // SAFETY: `place` gave this install exclusive writable ranges in the text writer
        // window and the Access::Write data window, disjoint from `module` and each other.
        let mut fixup_result = Ok(());
        host::write(&mut || unsafe {
            if logical > 0 {
                std::ptr::copy_nonoverlapping(src_text.as_ptr(), writer_text, logical);
            }
            if owned > logical {
                std::ptr::write_bytes(writer_text.add(logical), 0, owned - logical);
            }
            if data_len > 0 {
                std::ptr::copy_nonoverlapping(src_data.as_ptr(), data_ptr, data_len);
            }
            let text_dst = std::slice::from_raw_parts_mut(writer_text, logical);
            let data_dst = std::slice::from_raw_parts_mut(data_ptr, data_len);
            for &(row, address) in &slots {
                let slot_off = 8 * row as usize;
                data_dst[slot_off..slot_off + 8].copy_from_slice(&(address as u64).to_le_bytes());
            }
            fixup_result = fixup::apply(
                TARGET.arch(),
                (text_dst, t as u64),
                (data_dst, d as u64),
                module.text_fixups(),
                module.data_fixups(),
            );
        });
        fixup_result.map_err(Refusal::Fixup)?;
        // The data owner exists before any entry is published (PACK-9.7): an image
        // whose sites or literals a cause can outlive never installs without one.
        let literals = module.literals();
        let cause_data = match config.cause_data {
            Some(ops) if !module.sites().is_empty() || !literals.is_empty() => {
                // SAFETY: `data_ptr..data_ptr + data_len` is Access::Write and exclusively ours.
                let data_view = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };
                Some(
                    (ops.create)(&data_view[literals.clone()], module.sites())
                        .ok_or(Refusal::Capacity)?,
                )
            }
            _ => None,
        };
        if let Some(handle) = cause_data {
            if let Some(row) = cause_owner_row.filter(|row| slots.iter().any(|s| s.0 == *row)) {
                let slot_off = 8 * row as usize;
                // SAFETY: `data_ptr..data_ptr + data_len` is exclusively ours in the open window.
                host::write(&mut || unsafe {
                    let data_dst = std::slice::from_raw_parts_mut(data_ptr, data_len);
                    data_dst[slot_off..slot_off + 8]
                        .copy_from_slice(&(handle.slot_addr as u64).to_le_bytes());
                });
            }
        }
        let data_range = match cause_data {
            Some(handle) if handle.ro_literals_len != 0 => {
                (words + literals.start, handle.ro_literals_len)
            }
            _ => (0, 0),
        };
        let serial = room.slab.installs;
        let image = Arc::new(Image {
            private_runner_row,
            shared: self.0.clone(),
            digest,
            cohort: Some(cohort),
            text: t,
            data: d,
            bytes,
            cause_data,
            entries: ImageEntries::Native {
                entries: module.entries().collect(),
                bindable,
                descriptions,
            },
            slots: AtomicU32::new(0),
            retired: AtomicBool::new(false),
            retire: Some(Box::new(Retire {
                next: null_mut(),
                serial,
                digest,
                cohort: Some(cohort),
                text: (at, logical),
                owned,
                data: data_range,
                bytes,
                retired: false,
                cause_data,
            })),
        });
        let record = room
            .slab
            .cohorts
            .get_mut(&cohort)
            .ok_or(Refusal::Capacity)?;
        if let (Some(handle), true) = (cause_data, data_range.1 != 0) {
            record.data_owners.push(DataRow {
                start: data_range.0 as u32,
                length: data_range.1 as u32,
                owner: handle.owner,
                ro_base: handle.ro_literals_base,
            });
        }
        let row = Owner {
            start: at as u32,
            length: logical as u32,
            digest: digest.0[..16].try_into().unwrap(),
            image: Arc::downgrade(&image),
        };
        record.images.push((row, digest));
        record.live += 1;
        record.bytes += bytes;
        let slab = &mut *room.slab;
        slab.images.insert(digest, (serial, Arc::downgrade(&image)));
        slab.installs += 1;
        slab.installed += bytes;
        room.kept = true;
        Ok(image)
    }
}
