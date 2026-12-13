//! Physical size classes for charged task-heap blocks.
use crate::{
    block::own_prefix,
    heap::{MIN_PAGE_BYTES, SLAB},
    limit::LimitRecord,
};
use hirsel_core_layout::abi_layout;

const PAYER_BYTES: usize = size_of::<*mut LimitRecord>();
const _: () = assert!(
    own_prefix(abi_layout::NATIVE_GRAPH) + PAYER_BYTES <= i8::MAX as usize
        && own_prefix(abi_layout::NATIVE_RESOURCE) + PAYER_BYTES <= i8::MAX as usize
        && own_prefix(abi_layout::NATIVE_SPLIT_BYTES) + PAYER_BYTES <= i8::MAX as usize
);

// A 1 KiB guest sequence and its ownership/payer prefix share one slot.
const KIB_PAYLOAD_SLOT: usize = 1088;
/// Largest payload size routed directly to a slab head without `allocate_slow`.
pub const DIRECT_MAX_BYTES: usize = 16 * 1024;
pub const SLAB_BINS: usize = size_bin(SLAB / 2) as usize + 1;
// The most native pages a slab spans.
const _: () = assert!(SLAB / MIN_PAGE_BYTES <= u16::BITS as usize);

const fn size_bin(stride: usize) -> u8 {
    if stride <= 64 {
        return (stride / 8 - 1) as u8;
    }
    // Four classes per doubling above 64 bytes. Subtract one so the
    // power-of-two endpoint belongs to the preceding group.
    let group = (stride - 1).ilog2();
    let lane = ((stride - 1) >> (group - 2)) & 3;
    (8 + (group as usize - 6) * 4 + lane + (stride > KIB_PAYLOAD_SLOT) as usize) as u8
}

// Word-aligned blocks up to 1024 bytes map directly through a table;
// up to DIRECT_WORDS words take their stride and bin from a compact table;
// larger direct payloads up to DIRECT_MAX_BYTES compute the same four-lane
// class directly in integer ALU instructions without growing `.rodata`.
const DIRECT_WORDS: usize = KIB_PAYLOAD_SLOT / 8;

const MAX_DIRECT_PREFIX: usize = {
    let mut max = own_prefix(abi_layout::NATIVE_PLAIN);
    let kinds = [
        own_prefix(abi_layout::NATIVE_PRIVATE_BYTES),
        own_prefix(abi_layout::NATIVE_GRAPH),
        own_prefix(abi_layout::NATIVE_RESOURCE),
        own_prefix(abi_layout::NATIVE_SPLIT_BYTES),
    ];
    let mut i = 0;
    while i < kinds.len() {
        if kinds[i] > max {
            max = kinds[i];
        }
        i += 1;
    }
    max + PAYER_BYTES
};

// The 1088-byte lane is usable at alignments through 64. Above it the
// ordinary four lanes per doubling keep each slot aligned to its payload.
const fn class_stride(bytes: usize, align: usize) -> Option<usize> {
    if bytes > 1024 && bytes <= KIB_PAYLOAD_SLOT && align <= 64 {
        return Some(KIB_PAYLOAD_SLOT);
    }
    let rounded = if bytes <= 64 {
        Some(64)
    } else {
        bytes.checked_next_power_of_two()
    };
    let Some(rounded) = rounded else { return None };
    let grain = rounded / 8;
    let unit = if grain > align { grain } else { align };
    round_up(bytes, unit)
}

const DIRECT: [(u16, u8); DIRECT_WORDS + 1] = {
    let mut table = [(0, 0); DIRECT_WORDS + 1];
    let mut words = 1;
    while words <= DIRECT_WORDS {
        let stride = class_stride(words * 8, 8).unwrap();
        table[words] = (stride as u16, size_bin(stride));
        words += 1;
    }
    table
};

/// Compact 1-byte-per-word bin lookup for the release allocation fast path
/// (137 B = 3 cache lines vs 548 B for `DIRECT`), where `stride` is unused.
const DIRECT_BIN: [u8; DIRECT_WORDS + 1] = {
    let mut table = [0u8; DIRECT_WORDS + 1];
    let mut words = 1;
    while words <= DIRECT_WORDS {
        table[words] = DIRECT[words].1;
        words += 1;
    }
    table
};

// Direct classes fit a slab through DIRECT_MAX_BYTES plus the largest native prefix.
const _: () = {
    let max_direct_stride = class_stride(DIRECT_MAX_BYTES + MAX_DIRECT_PREFIX, 8).unwrap();
    assert!(
        DIRECT[DIRECT_WORDS].0 as usize <= MIN_PAGE_BYTES
            && (DIRECT[DIRECT_WORDS].1 as usize) < SLAB_BINS
            && max_direct_stride <= SLAB / 2
            && (size_bin(max_direct_stride) as usize) < SLAB_BINS
    );
};

#[derive(Clone, Copy)]
pub struct Class {
    pub stride: usize,
    pub align: usize,
    pub kind: u8,
    pub bin: u8,
    pub growable: bool,
    pub slab: bool,
    /// Negative displacement to a slab slot's payer word.
    pub payer_offset: i8,
}
impl Class {
    pub fn for_block(bytes: usize, align: usize, kind: u8, growable: bool) -> Option<Self> {
        if let Some(class) = Self::direct(bytes, align, kind, growable) {
            return Some(class);
        }
        let small = Self::rounded(bytes, align, kind, growable, true)?;
        if small.stride <= SLAB / 2 {
            Some(small)
        } else {
            Self::dedicated(bytes, align, kind, growable)
        }
    }

    pub fn dedicated(bytes: usize, align: usize, kind: u8, growable: bool) -> Option<Self> {
        Self::rounded(bytes, align, kind, growable, false)
    }

    #[inline(never)]
    fn rounded(bytes: usize, align: usize, kind: u8, growable: bool, slab: bool) -> Option<Self> {
        let align = align.max(8);
        let payer_offset = if slab { Self::payer_offset(kind) } else { 0 };
        let prefix = own_prefix(kind) + if slab { PAYER_BYTES } else { 0 };
        let offset = round_up(prefix, align)?;
        let bytes = bytes.max(1).checked_add(offset)?;
        let stride = class_stride(bytes, align)?;
        Some(Self {
            stride,
            align,
            kind,
            bin: size_bin(stride),
            growable,
            slab,
            payer_offset,
        })
    }
    /// A word-aligned slab class through `DIRECT_MAX_BYTES` (16 KiB). Every
    /// ownership prefix is a whole number of words.
    #[inline(always)]
    pub fn direct(bytes: usize, align: usize, kind: u8, growable: bool) -> Option<Self> {
        if align > 8 || bytes > DIRECT_MAX_BYTES {
            return None;
        }
        let prefix = own_prefix(kind) + PAYER_BYTES;
        let total = bytes.max(1) + prefix;
        let (stride, bin) = if total <= KIB_PAYLOAD_SLOT {
            let words = (total + 7) >> 3;
            let (stride, bin) = DIRECT[words];
            (usize::from(stride), bin)
        } else {
            // Above `KIB_PAYLOAD_SLOT`, `class_stride` uses 4 equal lanes per
            // doubling with grain `2^(group - 2) >= 256 >= align (8)`.
            let n = total - 1;
            let group = n.ilog2();
            let shift = group - 2;
            let q = n >> shift;
            let stride = (q + 1) << shift;
            let bin = (9 + (group as usize - 6) * 4 + (q & 3)) as u8;
            (stride, bin)
        };
        Some(Self {
            stride,
            align: 8,
            kind,
            bin,
            growable,
            slab: true,
            payer_offset: -(prefix as i8),
        })
    }

    /// Fast `(bin, payer_offset)` lookup for word-aligned slab allocations up to
    /// `DIRECT_MAX_BYTES`, skipping `stride` computation when observation is off.
    #[inline(always)]
    pub fn direct_bin_offset(bytes: usize, align: usize, kind: u8) -> Option<(u8, i8)> {
        if align > 8 || bytes > DIRECT_MAX_BYTES {
            return None;
        }
        let prefix = own_prefix(kind) + PAYER_BYTES;
        let total = bytes.max(1) + prefix;
        let bin = if total <= KIB_PAYLOAD_SLOT {
            DIRECT_BIN[(total + 7) >> 3]
        } else {
            let n = total - 1;
            let group = n.ilog2();
            let q = n >> (group - 2);
            (9 + (group as usize - 6) * 4 + (q & 3)) as u8
        };
        Some((bin, -(prefix as i8)))
    }

    #[inline(always)]
    const fn payer_offset(kind: u8) -> i8 {
        -((own_prefix(kind) + PAYER_BYTES) as i8)
    }

    pub fn offset(self) -> usize {
        (own_prefix(self.kind) + if self.slab { PAYER_BYTES } else { 0 })
            .next_multiple_of(self.align)
    }
    pub fn fits_slab(self) -> bool {
        self.slab
    }
}

#[inline(always)]
const fn round_up(bytes: usize, unit: usize) -> Option<usize> {
    match bytes.checked_add(unit - 1) {
        Some(padded) => Some(padded & !(unit - 1)),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block, context};

    #[test]
    fn direct_matches_rounded_across_all_sizes_up_to_16_kib() {
        let kinds = [
            abi_layout::NATIVE_PLAIN,
            abi_layout::NATIVE_PRIVATE_BYTES,
            abi_layout::NATIVE_GRAPH,
            abi_layout::NATIVE_RESOURCE,
            abi_layout::NATIVE_SPLIT_BYTES,
        ];
        for &kind in &kinds {
            for align in [1usize, 2, 4, 8] {
                for bytes in 0..=DIRECT_MAX_BYTES {
                    for growable in [false, true] {
                        let direct = Class::direct(bytes, align, kind, growable)
                            .expect("direct must cover all word-aligned sizes up to 16 KiB");
                        let rounded = Class::rounded(bytes, align, kind, growable, true)
                            .expect("rounded slab class");
                        assert_eq!(
                            direct.stride, rounded.stride,
                            "stride mismatch at bytes={bytes} kind={kind}"
                        );
                        assert_eq!(direct.align, rounded.align);
                        assert_eq!(direct.kind, rounded.kind);
                        assert_eq!(
                            direct.bin, rounded.bin,
                            "bin mismatch at bytes={bytes} kind={kind}"
                        );
                        assert_eq!(
                            Class::direct_bin_offset(bytes, align, kind),
                            Some((direct.bin, direct.payer_offset)),
                            "direct_bin_offset mismatch at bytes={bytes} kind={kind}"
                        );
                        assert_eq!(direct.growable, rounded.growable);
                        assert_eq!(direct.slab, rounded.slab);
                        assert_eq!(direct.payer_offset, rounded.payer_offset);
                        assert!(direct.stride <= SLAB / 2);
                        assert!(usize::from(direct.bin) < SLAB_BINS);
                    }
                }
            }
            assert!(Class::direct(DIRECT_MAX_BYTES + 1, 8, kind, false).is_none());
            assert!(Class::direct(64, 16, kind, false).is_none());
        }
    }

    #[test]
    fn direct_classes_up_to_16_kib_preserve_exact_mem24_charges() {
        const LIMIT: u64 = 4 << 20;
        let ctx = context::new(LIMIT);
        let boundaries = [
            0usize, 1, 8, 56, 64, 1024, 1080, 1081, 1088, 1280, 2040, 2048, 4088, 4096, 8184, 8192,
            12288, 16376, 16384, 16385, 24576, 32768, 65536,
        ];
        let mut live = Vec::new();
        let mut expected_used = 0u64;
        for &bytes in &boundaries {
            // Allocate two per boundary so the second hits the direct slab head fast path.
            for _ in 0..2 {
                let charge = bytes.max(1) as u64;
                let ptr = block::allocate(&ctx, ctx.payer(), Some(charge), bytes, 8, block::PLAIN)
                    .expect("within limit");
                expected_used += charge;
                assert_eq!(
                    ctx.available(),
                    LIMIT - expected_used,
                    "MEM-24 debit drift at bytes={bytes}"
                );
                live.push((ptr, charge));
            }
        }
        // Free and re-allocate once to exercise slab freelist reuse at every boundary.
        for (ptr, charge) in live.drain(..) {
            // SAFETY: exclusive live block owned by `ctx` with exact admitted charge.
            unsafe { block::free_in(&ctx, ptr, charge) };
            expected_used -= charge;
            assert_eq!(
                ctx.available(),
                LIMIT - expected_used,
                "MEM-24 refund drift"
            );
        }
        assert_eq!(expected_used, 0);
        assert_eq!(ctx.available(), LIMIT);
        for &bytes in &boundaries {
            let charge = bytes.max(1) as u64;
            let ptr = block::allocate(&ctx, ctx.payer(), Some(charge), bytes, 8, block::PLAIN)
                .expect("within limit after reuse");
            assert_eq!(ctx.available(), LIMIT - charge);
            // SAFETY: exclusive live block owned by `ctx` with exact admitted charge.
            unsafe { block::free_in(&ctx, ptr, charge) };
            assert_eq!(ctx.available(), LIMIT);
        }
    }
}
