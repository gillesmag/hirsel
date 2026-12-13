use super::{Cleanup, Counted, Limit, Res};
use std::collections::BTreeMap;

pub(super) struct Blk {
    pub(super) bytes: Vec<u8>,
    pub(super) align: u64,
    pub(super) live: bool,
    pub(super) limit: Option<Limit>,
    pub(super) charge: u64,
    pub(super) lent_size: Option<u64>,
    pub(super) res: Option<Res>,
    pub(super) counted: Option<Counted>,
    /// `None` for non-`alloc` blocks; `Some(None)` for region storage.
    pub(super) class: Option<Option<Cleanup>>,
    pub(super) fixed: bool,
    pub(super) private: bool,
}
// Pointer upper word is a monotonic block ID; empty index chunks are reclaimed while live blocks pin their chunk.
const BLOCK_CHUNK: usize = 4096;
pub(super) struct BlockChunk {
    pub(super) slots: Box<[u32; BLOCK_CHUNK]>,
    pub(super) live: usize,
}
#[derive(Default)]
pub(super) struct Blocks {
    pub(super) next: usize,
    pub(super) chunks: Vec<Option<Box<BlockChunk>>>,
    pub(super) entries: Vec<(usize, Blk)>,
}
impl Drop for Blocks {
    fn drop(&mut self) {
        for (_, block) in &mut self.entries {
            if block.private {
                zeroize::Zeroize::zeroize(&mut block.bytes);
            }
        }
    }
}
impl Blocks {
    pub(super) fn insert(&mut self, block: Blk) -> usize {
        assert!(
            self.next < u32::MAX as usize,
            "evaluator block identity space exhausted (a run stop, not Capacity)"
        );
        let id = self.next;
        self.next += 1;
        let c = id / BLOCK_CHUNK;
        if c == self.chunks.len() {
            self.chunks.push(Some(Box::new(BlockChunk {
                slots: Box::new([0; BLOCK_CHUNK]),
                live: 0,
            })));
        }
        let chunk = self.chunks[c].as_mut().unwrap();
        chunk.slots[id % BLOCK_CHUNK] = (self.entries.len() + 1) as u32;
        chunk.live += 1;
        self.entries.push((id, block));
        id
    }
    pub(super) fn slot(&self, id: usize) -> Option<usize> {
        let chunk = self.chunks.get(id / BLOCK_CHUNK)?.as_ref()?;
        let slot = chunk.slots[id % BLOCK_CHUNK];
        (slot != 0).then_some(slot.wrapping_sub(1) as usize)
    }
    pub(super) fn copy_bytes(&mut self, from: (usize, usize), to: (usize, usize), len: usize) {
        let (src, start) = from;
        let (dst, at) = to;
        if src == dst {
            self[dst].bytes.copy_within(start..start + len, at);
        } else {
            let slots = [
                self.slot(src).expect("live source"),
                self.slot(dst).expect("live destination"),
            ];
            let [source, dest] = self
                .entries
                .get_disjoint_mut(slots)
                .expect("distinct live blocks");
            dest.1.bytes[at..at + len].copy_from_slice(&source.1.bytes[start..start + len]);
        }
    }
    pub(super) fn remove(&mut self, id: usize) -> Blk {
        let slot = self.slot(id).expect("free of a non-block");
        let chunk = self.chunks[id / BLOCK_CHUNK].as_mut().unwrap();
        chunk.slots[id % BLOCK_CHUNK] = 0;
        chunk.live -= 1;
        if chunk.live == 0 && id / BLOCK_CHUNK < self.next / BLOCK_CHUNK {
            self.chunks[id / BLOCK_CHUNK] = None;
        }
        let (_, mut block) = self.entries.swap_remove(slot);
        if block.private {
            zeroize::Zeroize::zeroize(&mut block.bytes);
        }
        if let Some(&(moved, _)) = self.entries.get(slot) {
            self.chunks[moved / BLOCK_CHUNK].as_mut().unwrap().slots[moved % BLOCK_CHUNK] =
                (slot + 1) as u32;
        }
        // Shrink with hysteresis so storage tracks live blocks, not peak.
        if self.entries.capacity() > 256 && self.entries.len() < self.entries.capacity() / 4 {
            self.entries.shrink_to((2 * self.entries.len()).max(256));
        }
        block
    }
}
static DEAD_BLOCK: Blk = Blk {
    bytes: Vec::new(),
    align: 8,
    live: false,
    limit: None,
    charge: 0,
    lent_size: None,
    res: None,
    counted: None,
    class: None,
    fixed: false,
    private: false,
};
impl std::ops::Index<usize> for Blocks {
    type Output = Blk;
    fn index(&self, id: usize) -> &Blk {
        self.slot(id)
            .map_or(&DEAD_BLOCK, |slot| &self.entries[slot].1)
    }
}
impl std::ops::IndexMut<usize> for Blocks {
    fn index_mut(&mut self, id: usize) -> &mut Blk {
        let slot = self.slot(id).expect("use of a freed block");
        &mut self.entries[slot].1
    }
}

#[cfg(test)]
#[path = "block_table_tests.rs"]
mod block_table_tests;

impl<'m, H: super::Host<'m>> super::Machine<'m, H> {
    pub(super) fn block_with_bytes(
        &mut self,
        bytes: Vec<u8>,
        limit: Option<Limit>,
        charge: u64,
        res: Option<Res>,
    ) -> u64 {
        let id = self.mem.insert(Blk {
            bytes,
            align: 8,
            live: true,
            limit,
            charge,
            lent_size: None,
            res,
            counted: None,
            class: None,
            fixed: false,
            private: false,
        });
        super::ptr(id, 0)
    }
}
