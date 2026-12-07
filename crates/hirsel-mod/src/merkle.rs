//! Binary Merkle tree over a module's 32-byte block table digests.
//!
//! An empty table hashes to `SHA-256("hirsel.mod.v2.empty")`; a single block
//! digest is its own root; internal nodes hash pairs with domain
//! `"hirsel.mod.v2.node"`; an odd trailing node at any level is promoted
//! unchanged.

use crate::geometry::DIGEST;
use hirsel_core_ids::ContentHash;

fn empty_root() -> ContentHash {
    ContentHash::of_parts("hirsel.mod.v2.empty", [] as [&[u8]; 0])
}

fn node(left: ContentHash, right: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.mod.v2.node", [&left.0[..], &right.0[..]])
}

/// The Merkle root of a packed `32 * blocks`-byte block table.
pub(crate) fn merkle_root(table: &[u8]) -> ContentHash {
    debug_assert_eq!(table.len() % DIGEST, 0);
    let count = table.len() / DIGEST;
    if count == 0 {
        return empty_root();
    }
    let mut level: Vec<ContentHash> = table
        .chunks_exact(DIGEST)
        .map(|chunk| ContentHash(chunk.try_into().unwrap()))
        .collect();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            if pair.len() == 2 {
                next.push(node(pair[0], pair[1]));
            } else {
                next.push(pair[0]);
            }
        }
        level = next;
    }
    level[0]
}

/// Retained Merkle levels for O(k log N) root updates when `k` leaves change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MerkleTree {
    levels: Vec<Vec<ContentHash>>,
}

impl MerkleTree {
    pub(crate) fn from_table(table: &[u8]) -> Self {
        debug_assert_eq!(table.len() % DIGEST, 0);
        let count = table.len() / DIGEST;
        if count == 0 {
            return Self { levels: Vec::new() };
        }
        let leaves: Vec<ContentHash> = table
            .chunks_exact(DIGEST)
            .map(|chunk| ContentHash(chunk.try_into().unwrap()))
            .collect();
        let mut levels = vec![leaves];
        while levels.last().unwrap().len() > 1 {
            let cur = levels.last().unwrap();
            let mut next = Vec::with_capacity(cur.len().div_ceil(2));
            for pair in cur.chunks(2) {
                if pair.len() == 2 {
                    next.push(node(pair[0], pair[1]));
                } else {
                    next.push(pair[0]);
                }
            }
            levels.push(next);
        }
        Self { levels }
    }

    pub(crate) fn root(&self) -> ContentHash {
        self.levels
            .last()
            .and_then(|top| top.first())
            .copied()
            .unwrap_or_else(empty_root)
    }

    /// Update the leaves named in `dirty` from `table` and recompute only their
    /// ancestors. Returns the new root and the number of internal node hashes
    /// computed.
    pub(crate) fn update(&mut self, dirty: &[usize], table: &[u8]) -> (ContentHash, usize) {
        if self.levels.is_empty() || dirty.is_empty() {
            return (self.root(), 0);
        }
        let mut indices: Vec<usize> = dirty.to_vec();
        indices.sort_unstable();
        indices.dedup();
        for &idx in &indices {
            let at = DIGEST * idx;
            self.levels[0][idx] = ContentHash(table[at..at + DIGEST].try_into().unwrap());
        }
        let mut ops = 0usize;
        for depth in 0..self.levels.len() - 1 {
            let mut parents = Vec::with_capacity(indices.len());
            for &idx in &indices {
                let p = idx / 2;
                if parents.last() != Some(&p) {
                    parents.push(p);
                }
            }
            let (below, above) = self.levels.split_at_mut(depth + 1);
            let cur = &below[depth];
            let next = &mut above[0];
            for &p in &parents {
                let left = cur[2 * p];
                next[p] = if 2 * p + 1 < cur.len() {
                    ops += 1;
                    node(left, cur[2 * p + 1])
                } else {
                    left
                };
            }
            indices = parents;
        }
        (self.root(), ops)
    }
}
