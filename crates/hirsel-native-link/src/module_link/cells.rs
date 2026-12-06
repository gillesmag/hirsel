//! Where a link puts its cells: a pure function of the set of `(key, align, len)`
//! it places, so neither member order nor an edit's history reaches the bytes.
//!
//! Cells of one alignment fall into size classes that step by a quarter. Each class
//! is a table of equal slots; a cell's home slot comes from its key, and the cells of
//! a class lie in key order around the table from their homes on, each in the first
//! free slot at or after its home (linear probing in Robin Hood order, ties broken by
//! key). At edit density a table has a power-of-two capacity at least twice its count,
//! so an inserted or removed cell moves only the run it joins; a packed table has
//! exactly as many slots as cells. The tables follow one another by `(align, size)`.
use hirsel_core_ids::ContentHash;
use hirsel_mod::Density;
use std::collections::BTreeMap;

/// One cell to place.
#[derive(Clone, Copy, Debug)]
pub(super) struct Item {
    pub(super) key: ContentHash,
    pub(super) align: u64,
    pub(super) len: u64,
}

/// Each item's offset from the start of the region, and the region's length.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Placed {
    pub(super) offsets: Vec<u64>,
    pub(super) len: u64,
}

/// The slot size of the class a cell of `len` bytes and `align` falls in, where the
/// smallest slot holds `least` bytes.
pub(super) fn class(align: u64, len: u64, least: u64) -> u64 {
    let mut size = least.max(align).next_multiple_of(align);
    while size < len {
        size = (5 * size).div_ceil(4).next_multiple_of(align);
    }
    size
}

/// The slots a class of `count` cells has.
pub(super) fn capacity(density: Density, count: usize) -> usize {
    match density {
        Density::Edit => (2 * count).next_power_of_two(),
        Density::Packed => count,
    }
}

/// The home slot of `key` in a table of `cap` slots.
pub(super) fn home(key: &ContentHash, cap: usize) -> usize {
    let word = u64::from_le_bytes(key.0[..8].try_into().unwrap());
    ((u128::from(word) * cap as u128) >> 64) as usize
}

/// The slots of a table of `cap` slots that cells with these homes take, given in
/// `(home, key)` order: each takes the first free slot at or after its home. The
/// cells that run past the end wrap to the start, ahead of the cells homed there.
pub(super) fn slots(homes: &[usize], cap: usize) -> Vec<usize> {
    let n = homes.len();
    debug_assert!(n <= cap && homes.windows(2).all(|pair| pair[0] <= pair[1]));
    // The run that wraps holds `carry` slots at the start of the table: the
    // farthest the unwrapped run reaches past the end.
    let carry = homes
        .iter()
        .enumerate()
        .map(|(i, &home)| (home + n - i).saturating_sub(cap))
        .max()
        .unwrap_or(0);
    let mut next = carry;
    homes
        .iter()
        .map(|&home| {
            let at = home.max(next);
            next = at + 1;
            at % cap
        })
        .collect()
}

/// Place `items`, the smallest slot holding `least` bytes. Two items with one key are
/// refused: a key names one cell.
pub(super) fn place(items: &[Item], density: Density, least: u64) -> Result<Placed, String> {
    let mut classes: BTreeMap<(u64, u64), Vec<(ContentHash, usize)>> = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        let align = item.align.max(1);
        if !align.is_power_of_two() {
            return Err(format!("a cell aligned to {align}"));
        }
        classes
            .entry((align, class(align, item.len, least)))
            .or_default()
            .push((item.key, i));
    }
    let mut keys: Vec<&ContentHash> = items.iter().map(|item| &item.key).collect();
    keys.sort_unstable();
    if keys.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("two cells of the link have one key".into());
    }
    let mut offsets = vec![0; items.len()];
    let mut end = 0u64;
    for ((align, size), mut cells) in classes {
        let cap = capacity(density, cells.len());
        let mut order: Vec<(usize, ContentHash, usize)> = cells
            .drain(..)
            .map(|(key, i)| (home(&key, cap), key, i))
            .collect();
        order.sort_unstable();
        let homes: Vec<usize> = order.iter().map(|&(home, _, _)| home).collect();
        let start = end.next_multiple_of(align);
        for (&(_, _, i), slot) in order.iter().zip(slots(&homes, cap)) {
            offsets[i] = start + slot as u64 * size;
        }
        end = (cap as u64)
            .checked_mul(size)
            .and_then(|table| start.checked_add(table))
            .ok_or("the cells exceed the address space")?;
    }
    Ok(Placed { offsets, len: end })
}
