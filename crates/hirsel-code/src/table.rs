//! The band tables: which image owns a code address, and which cause owner holds a
//! literal range (PACK-9).
//!
//! A band is divided into chunks. Each chunk has one immutable sorted array of the
//! rows that overlap it, reached through a directory. A writer builds new arrays and
//! swaps directory entries; a reader counts itself in one of two reader counts before
//! it loads an entry, and a writer frees a replaced array only after both counts have
//! drained once since the swap. A reader never waits, allocates nothing and takes no
//! lock, so any number of readers may search at once and a signal handler may be one,
//! even one that interrupts another reader or the writer on its own thread.

use super::Image;
use std::ptr::null_mut;
use std::sync::Weak;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

const CHUNK: usize = 2 << 20;

/// A row of a band table: a range of the band and what a reader learns from it.
pub(crate) trait Row: Clone {
    /// The range's offset in the band and its length.
    fn range(&self) -> (u32, u32);
}

/// One image's text: its offset in the text band, its length, the first 16 bytes of
/// its module digest and the image itself, which a reader may pin while its hazard
/// slot names the row's array.
#[derive(Clone)]
pub(crate) struct Owner {
    pub(crate) start: u32,
    pub(crate) length: u32,
    pub(crate) digest: [u8; 16],
    pub(crate) image: Weak<Image>,
}

impl Row for Owner {
    fn range(&self) -> (u32, u32) {
        (self.start, self.length)
    }
}

/// The image that owns a code address and the address's offset in the image's text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hit {
    /// The first 16 bytes of the module digest.
    pub digest: [u8; 16],
    pub offset: u32,
}

/// One live image's literal range in the data band, paired with its independent
/// R/NX `CauseData` owner and copied literal base address (PACK-9.7).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DataRow {
    pub(crate) start: u32,
    pub(crate) length: u32,
    pub(crate) owner: usize,
    pub(crate) ro_base: usize,
}

impl Row for DataRow {
    fn range(&self) -> (u32, u32) {
        (self.start, self.length)
    }
}

type Rows<R> = AtomicPtr<Vec<R>>;

pub(crate) struct Table<R> {
    base: usize,
    bytes: usize,
    chunks: Box<[Rows<R>]>,
    /// Which of `readers` a reader that starts now counts itself in (its low bit).
    phase: AtomicUsize,
    /// The readers searching now, by the phase each started in.
    readers: [AtomicUsize; 2],
}

impl<R: Row> Table<R> {
    pub(crate) fn new(base: usize, bytes: usize) -> Self {
        Self {
            base,
            bytes,
            chunks: (0..bytes.div_ceil(CHUNK))
                .map(|_| Rows::default())
                .collect(),
            phase: AtomicUsize::new(0),
            readers: [const { AtomicUsize::new(0) }; 2],
        }
    }

    /// What `with` makes of the row that holds all of `[at, at + length)` and of the
    /// range's offset in that row. `with` runs while this reader is counted, so the
    /// writer that removes the row has not returned. Wait-free, and async-signal-safe
    /// when `with` is.
    pub(crate) fn find<T>(
        &self,
        at: usize,
        length: usize,
        with: impl FnOnce(&R, usize) -> T,
    ) -> Option<T> {
        let offset = at
            .checked_sub(self.base)
            .filter(|offset| *offset < self.bytes)?;
        let entry = &self.chunks[offset / CHUNK];
        let count = &self.readers[self.phase.load(Ordering::SeqCst) & 1];
        count.fetch_add(1, Ordering::SeqCst);
        let rows = entry.load(Ordering::SeqCst);
        // SAFETY: this reader was counted before it loaded the entry. A writer frees an
        // array only after taking it out of the directory and then seeing each count
        // at zero; if it saw this reader's count at zero, it did so before the count
        // above, so the load above found the array that replaced it.
        let found = unsafe { rows.as_ref() }.and_then(|held| {
            let after = held.partition_point(|row| row.range().0 as usize <= offset);
            after
                .checked_sub(1)
                .map(|at| (&held[at], offset - held[at].range().0 as usize))
                .filter(|(row, inside)| {
                    inside
                        .checked_add(length)
                        .is_some_and(|end| end <= row.range().1 as usize)
                })
                .map(|(row, inside)| with(row, inside))
        });
        count.fetch_sub(1, Ordering::SeqCst);
        found
    }

    /// Replace the rows that start in `[from, to)` of the band with `rows`, which lie
    /// in it. One writer runs at a time; it returns when no reader holds an array it
    /// replaced. A signal handler must not be the writer.
    pub(crate) fn change(&self, (from, to): (usize, usize), rows: &[R]) {
        if to <= from {
            return;
        }
        let mut replaced = Vec::new();
        for chunk in from / CHUNK..=(to - 1) / CHUNK {
            let entry = &self.chunks[chunk];
            let held = entry.load(Ordering::SeqCst);
            let ends = (chunk * CHUNK, (chunk + 1) * CHUNK);
            let mut next: Vec<R> = Vec::new();
            if !held.is_null() {
                // SAFETY: only a writer frees an array, and this is the one writer.
                let kept = unsafe { &*held }.iter();
                let stays = |row: &&R| !(from..to).contains(&(row.range().0 as usize));
                next.extend(kept.filter(stays).cloned());
            }
            let overlaps = |row: &&R| {
                let (start, length) = row.range();
                (start as usize) < ends.1 && (start + length) as usize > ends.0
            };
            next.extend(rows.iter().filter(overlaps).cloned());
            next.sort_by_key(|row| row.range().0);
            let next = match next.is_empty() {
                true => null_mut(),
                false => Box::into_raw(Box::new(next)),
            };
            entry.store(next, Ordering::SeqCst);
            if !held.is_null() {
                replaced.push(held);
            }
        }
        if replaced.is_empty() {
            return;
        }
        // Readers that start after a flip count in the other phase, so each phase
        // drains even while new readers keep arriving.
        for _ in 0..2 {
            let drained = self.phase.fetch_add(1, Ordering::SeqCst) & 1;
            while self.readers[drained].load(Ordering::SeqCst) != 0 {
                std::thread::yield_now();
            }
        }
        for held in replaced {
            // SAFETY: the array left the directory above, and every reader counted
            // before that has finished: both counts reached zero since.
            drop(unsafe { Box::from_raw(held) });
        }
    }
}

impl<R> Drop for Table<R> {
    fn drop(&mut self) {
        for entry in &mut self.chunks {
            let held = *entry.get_mut();
            if !held.is_null() {
                // SAFETY: nothing else reaches the table.
                drop(unsafe { Box::from_raw(held) });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    fn nest(table: &Table<DataRow>, depth: usize, at: usize) -> Option<usize> {
        match depth {
            0 => table.find(at, 1, |row, offset| row.ro_base + offset),
            _ => table.find(at, 1, |_, _| nest(table, depth - 1, at))?,
        }
    }

    /// A fault or sampling handler may interrupt a reader on its own thread while every
    /// other reader is busy: a find nested inside any number of finds still returns.
    #[test]
    fn nested_find_never_waits_for_an_outer_reader() {
        let base = 0x1000_0000usize;
        let table = Arc::new(Table::<DataRow>::new(base, CHUNK));
        let row = DataRow {
            start: 0,
            length: 64,
            owner: 7,
            ro_base: 0x2000,
        };
        table.change((0, 64), &[row]);
        let probe = Arc::clone(&table);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(nest(&probe, 256, base + 12)));
        let found = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("a nested Table::find waited on its own thread");
        assert_eq!(found, Some(0x2000 + 12));
    }
}
